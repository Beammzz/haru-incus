//! The file explorer's side on the host: folders and files of an instance
//! (through Incus's SFTP) or of the host itself (through OpenSSH's
//! `sftp-server`). Paths and contents are never logged.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::{Child, Command};
use tokio::time::timeout;

use crate::incus::{Incus, err, instance_path, parse};
use crate::link::Ctx;
use crate::sftp::{self, Attrs, Sftp};
use crate::streams::{Input, StreamEnd, StreamIo};

/// Entries of a folder that are given; the rest is left out.
pub const MAX_ENTRIES: usize = 5000;
const MAX_PATH: usize = 4096;
/// Bytes of the names and link targets that a list gives; the rest is left out.
const MAX_LIST: usize = 2 << 20;
/// Bytes kept of what is still to be deleted, so that a server that never comes
/// to an end can't fill the memory. It is enough for a million files in a folder.
/// The memory really used can be 2 to 4 times as much: lists have room to grow,
/// short names take more than their length, and a folder's entries are still
/// there while its subfolders are queued.
const MAX_KEPT: usize = 128 << 20;
/// Counted for an entry besides its name.
const ENTRY: usize = 64;
/// How long an op may take, a bit less than the hub waits. Else those of a
/// server that hangs would take the place of all other requests to this host.
const OP_TIMEOUT: Duration = Duration::from_secs(40);
const REMOVE_TIMEOUT: Duration = Duration::from_secs(290);
/// How long the error of an upload waits for its cleanup, which then goes on by
/// itself. With the longest answer it is still less than the hub waits.
const CLEAN_UP_WAIT: Duration = Duration::from_secs(10);
/// Starting Incus's file server for a stopped instance mounts its disk.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

type Result<T> = std::result::Result<T, RpcError>;

/// Whose files.
#[derive(Default, Deserialize)]
struct Of {
    /// Without it, the host's.
    instance: Option<String>,
    /// The instance's; without it `default`.
    project: Option<String>,
}

#[derive(Deserialize)]
struct PathArgs {
    #[serde(flatten)]
    of: Of,
    path: String,
    #[serde(default)]
    recursive: bool,
}

#[derive(Deserialize)]
struct MoveArgs {
    #[serde(flatten)]
    of: Of,
    path: String,
    to: String,
}

#[derive(Deserialize)]
struct WriteArgs {
    #[serde(flatten)]
    of: Of,
    path: String,
    size: u64,
    overwrite: bool,
}

/// `files.list`, `files.mkdir`, `files.move` and `files.remove`.
pub async fn handle(ctx: &Ctx, op: &str, args: Value) -> Result<Value> {
    within(op, async {
        match op {
            "files.list" => {
                let args: PathArgs = parse(args)?;
                let path = check(&args.path)?;
                let mut files = Files::open(ctx, &args.of).await?;
                files.list(path).await
            }
            "files.mkdir" => {
                let args: PathArgs = parse(args)?;
                let path = check(&args.path)?;
                let mut files = Files::open(ctx, &args.of).await?;
                files.make_folder(path).await.map(|()| Value::Null)
            }
            "files.move" => {
                let args: MoveArgs = parse(args)?;
                let (from, to) = (check(&args.path)?, check(&args.to)?);
                let mut files = Files::open(ctx, &args.of).await?;
                files.rename(from, to).await.map(|()| Value::Null)
            }
            "files.remove" => {
                let args: PathArgs = parse(args)?;
                // Before there is any connection that could delete something.
                let path = check_removable(&args.path)?;
                let mut files = Files::open(ctx, &args.of).await?;
                files
                    .remove(path, args.recursive)
                    .await
                    .map(|()| Value::Null)
            }
            _ => Err(err("unknown_op", format!("unknown op {op:?}"))),
        }
    })
    .await
}

/// `work`, given up after the time that `op` has.
async fn within(op: &str, work: impl Future<Output = Result<Value>>) -> Result<Value> {
    let limit = match op {
        "files.remove" => REMOVE_TIMEOUT,
        _ => OP_TIMEOUT,
    };
    timeout(limit, work)
        .await
        .map_err(|_| err("files_failed", "the file server took too long"))?
}

/// Stream kind `files.read {instance?, project?, path}`: `{"size": n}` and a line feed,
/// then the file.
pub async fn read(ctx: &Ctx, args: Value, io: StreamIo) -> StreamEnd {
    tokio::select! {
        biased;
        () = io.output.closed() => StreamEnd::default(),
        sent = send_file(ctx, args, &io) => ended(sent),
    }
}

/// Stream kind `files.write {instance?, project?, path, size, overwrite}`: takes `size`
/// bytes and answers each piece with its length as a big-endian `u32`. The file
/// is there under its name only once all has come.
pub async fn write(ctx: &Arc<Ctx>, args: Value, io: StreamIo) -> StreamEnd {
    // Not dropped when the stream is closed: it has to clean up.
    ended(receive_file(ctx, args, io).await)
}

pub(crate) fn ended(result: Result<()>) -> StreamEnd {
    result.map_or_else(StreamEnd::from, |()| StreamEnd::default())
}

/// The path without a `/` at its end (`/` itself stays), if it is one that
/// [`Files`] takes.
fn check(path: &str) -> Result<&str> {
    let bad = |why: &str| Err(err("bad_args", format!("path: {why}")));
    if !path.starts_with('/') {
        return bad("it must start with '/'");
    }
    if path.len() > MAX_PATH || path.contains('\0') {
        return bad("it is too long or has a NUL");
    }
    if path.split('/').any(|part| part == "." || part == "..") {
        return bad("no '.' or '..' in it");
    }
    let path = path.trim_end_matches('/');
    Ok(if path.is_empty() { "/" } else { path })
}

/// [`check`], and it isn't `/`.
fn check_removable(path: &str) -> Result<&str> {
    match check(path)? {
        "/" => Err(err("bad_args", "path: '/' can't be deleted")),
        path => Ok(path),
    }
}

/// The folder a path is in, and its name there. `None` for `/`.
fn split(path: &str) -> Option<(&str, &str)> {
    let (folder, name) = path.rsplit_once('/')?;
    let folder = match folder.trim_end_matches('/') {
        "" => "/",
        folder => folder,
    };
    (!name.is_empty()).then_some((folder, name))
}

fn join(folder: &[u8], name: &[u8]) -> Vec<u8> {
    let mut path = folder.to_vec();
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(name);
    path
}

fn exists() -> RpcError {
    err("exists", "there is already something with this name")
}

/// Why a file couldn't be put in the place of another one.
fn not_replaced(e: sftp::Error) -> RpcError {
    const MOUNTED: &str = "mounted on its own, as /etc/hosts in an OCI container is: \
                           change it in a shell";
    match e {
        // What Incus's server says; OpenSSH's gives no reason.
        sftp::Error::Failed(text) if text.contains("resource busy") => {
            err("files_failed", format!("this file is {MOUNTED}"))
        }
        sftp::Error::Failed(text) => {
            err("files_failed", format!("{text}. Or the file is {MOUNTED}"))
        }
        e => e.into(),
    }
}

fn too_many() -> RpcError {
    err(
        "files_failed",
        "there are too many files and folders in it: delete it in a shell",
    )
}

fn not_a_file() -> RpcError {
    err("not_a_file", "this is not a regular file")
}

/// `file`, `folder`, `link` or `other`.
fn kind(attrs: &Attrs) -> &'static str {
    if attrs.is_file() {
        "file"
    } else if attrs.is_folder() {
        "folder"
    } else if attrs.is_link() {
        "link"
    } else {
        "other"
    }
}

struct Files {
    sftp: Sftp,
    /// The host's `sftp-server`, killed when this is dropped.
    _server: Option<Child>,
}

impl Files {
    async fn open(ctx: &Ctx, of: &Of) -> Result<Files> {
        let open = async {
            match &of.instance {
                Some(name) => {
                    let path = instance_path(of.project.as_deref(), name, "sftp")?;
                    Self::instance(&ctx.incus, &path).await
                }
                None => Self::host(ctx.sftp_server.as_deref()).await,
            }
        };
        timeout(CONNECT_TIMEOUT, open)
            .await
            .map_err(|_| err("files_failed", "the file server didn't start in time"))?
    }

    /// Through Incus's file server at `path`.
    async fn instance(incus: &Incus, path: &str) -> Result<Files> {
        let socket = incus.upgrade(path, "sftp").await?;
        Ok(Files {
            sftp: Sftp::start(socket).await?,
            _server: None,
        })
    }

    async fn host(server: Option<&Path>) -> Result<Files> {
        let Some(program) = server else {
            let why = "the agent on this host was started without --sftp-server";
            return Err(err("unsupported", why));
        };
        let mut child = Command::new(program)
            // Its log would have every path.
            .args(["-l", "QUIET"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| err("files_failed", format!("starting sftp-server: {e}")))?;
        let (input, output) = (child.stdin.take(), child.stdout.take());
        let io = tokio::io::join(output.expect("piped"), input.expect("piped"));
        Ok(Files {
            sftp: Sftp::start(io).await?,
            _server: Some(child),
        })
    }

    async fn list(&mut self, path: &str) -> Result<Value> {
        let handle = match self.sftp.open_folder(path.as_bytes()).await {
            Ok(handle) => handle,
            // Servers say different things about a file.
            Err(e) => {
                let attrs = self.sftp.stat(path.as_bytes()).await?;
                if attrs.is_folder() {
                    return Err(e.into());
                }
                return Err(err("not_a_folder", "this is not a folder"));
            }
        };
        let mut found = Vec::new();
        let mut bytes = 0;
        while let Some(more) = self.sftp.read_folder(&handle).await? {
            bytes += more.iter().map(|(name, _)| name.len()).sum::<usize>();
            found.extend(more);
            if found.len() > MAX_ENTRIES || bytes > MAX_LIST {
                break;
            }
        }
        self.sftp.close(handle).await?;
        let mut truncated = found.len() > MAX_ENTRIES;
        found.truncate(MAX_ENTRIES);
        let mut entries = Vec::with_capacity(found.len());
        let mut left = MAX_LIST;
        for (name, attrs) in found {
            let Some(rest) = left.checked_sub(name.len()) else {
                truncated = true;
                break;
            };
            left = rest;
            let mut entry = json!({
                "name": String::from_utf8_lossy(&name),
                "kind": kind(&attrs),
                "size": attrs.size,
                "mode": attrs.mode & 0o7777,
                "uid": attrs.uid,
                "gid": attrs.gid,
                "modified": attrs.modified,
            });
            if attrs.is_link() {
                let path = join(path.as_bytes(), &name);
                // Without them the link is still listed: it may be broken.
                if let Ok(target) = self.sftp.read_link(&path).await {
                    left = left.saturating_sub(target.len());
                    entry["target"] = json!(String::from_utf8_lossy(&target));
                }
                if let Ok(target) = self.sftp.stat(&path).await {
                    entry["target_kind"] = json!(kind(&target));
                }
            }
            entries.push(entry);
        }
        Ok(json!({"entries": entries, "truncated": truncated}))
    }

    async fn make_folder(&mut self, path: &str) -> Result<()> {
        if self.sftp.find(path.as_bytes()).await?.is_some() {
            return Err(exists());
        }
        self.sftp.make_folder(path.as_bytes()).await?;
        if let Some((uid, gid)) = self.folder_owner(path).await {
            let path = path.as_bytes();
            // It stays root's if this fails. The folder's owner could have put
            // a link in its place by now.
            if self.on_host() {
                let _ = self.sftp.set_link_owner(path, uid, gid).await;
            } else if self.sftp.lstat(path).await?.is_folder() {
                let _ = self.sftp.set_path_owner(path, uid, gid).await;
            }
        }
        Ok(())
    }

    /// The host's server is OpenSSH's, which can do more than Incus's.
    fn on_host(&self) -> bool {
        self._server.is_some()
    }

    /// Who owns the folder that `path` is in: something new there belongs to
    /// them, not to root.
    async fn folder_owner(&mut self, path: &str) -> Option<(u32, u32)> {
        let (folder, _) = split(path)?;
        let folder = self.sftp.stat(folder.as_bytes()).await.ok()?;
        Some((folder.uid, folder.gid))
    }

    async fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        if from == "/" || to == "/" {
            return Err(err("bad_args", "path: '/' can't be moved"));
        }
        if to.strip_prefix(from).is_some_and(|r| r.starts_with('/')) {
            return Err(err("bad_args", "path: a folder can't go into itself"));
        }
        self.sftp.lstat(from.as_bytes()).await?;
        if self.sftp.find(to.as_bytes()).await?.is_some() {
            return Err(exists());
        }
        Ok(self.sftp.rename(from.as_bytes(), to.as_bytes()).await?)
    }

    async fn remove(&mut self, path: &str, recursive: bool) -> Result<()> {
        let path = check_removable(path)?.as_bytes();
        if !self.sftp.lstat(path).await?.is_folder() {
            return Ok(self.sftp.remove_file(path).await?);
        }
        if recursive {
            return self.remove_tree(path.to_vec()).await;
        }
        match self.sftp.remove_folder(path).await {
            Err(sftp::Error::Failed(text)) => {
                let handle = self.sftp.open_folder(path).await?;
                while let Some(entries) = self.sftp.read_folder(&handle).await? {
                    if !entries.is_empty() {
                        return Err(err("not_empty", "the folder isn't empty"));
                    }
                }
                Err(err("files_failed", text))
            }
            result => Ok(result?),
        }
    }

    /// Delete a folder and all in it. A link in it is deleted, not followed.
    async fn remove_tree(&mut self, path: Vec<u8>) -> Result<()> {
        // What `folders` holds.
        let mut kept = path.len() + ENTRY;
        // The folder on top is emptied first, then those under it.
        let mut folders = vec![(path, false)];
        while let Some((path, emptied)) = folders.pop() {
            kept -= path.len() + ENTRY;
            if emptied {
                self.sftp.remove_folder(&path).await?;
                continue;
            }
            // It may have become a link since it was listed.
            if !self.sftp.lstat(&path).await?.is_folder() {
                self.sftp.remove_file(&path).await?;
                continue;
            }
            let handle = self.sftp.open_folder(&path).await?;
            let mut entries = Vec::new();
            let mut listed = 0;
            while let Some(more) = self.sftp.read_folder(&handle).await? {
                let sizes = more.iter().map(|(name, _)| name.len() + ENTRY);
                listed += sizes.sum::<usize>();
                if kept + listed > MAX_KEPT {
                    return Err(too_many());
                }
                entries.extend(more);
            }
            self.sftp.close(handle).await?;
            kept += path.len() + ENTRY;
            folders.push((path.clone(), true));
            for (name, attrs) in entries {
                let entry = join(&path, &name);
                // Linux can't open it either. It also limits the depth.
                if entry.len() > MAX_PATH {
                    return Err(err(
                        "files_failed",
                        "a path in it is too long: delete it in a shell",
                    ));
                }
                if attrs.is_folder() {
                    kept += entry.len() + ENTRY;
                    if kept > MAX_KEPT {
                        return Err(too_many());
                    }
                    folders.push((entry, false));
                } else {
                    self.sftp.remove_file(&entry).await?;
                }
            }
        }
        Ok(())
    }
}

async fn send_file(ctx: &Ctx, args: Value, io: &StreamIo) -> Result<()> {
    let args: PathArgs = parse(args)?;
    let path = check(&args.path)?.as_bytes();
    let mut files = Files::open(ctx, &args.of).await?;
    // Opening a pipe would wait for its other end, and a device never ends.
    let attrs = files.sftp.stat(path).await?;
    if !attrs.is_file() {
        return Err(not_a_file());
    }
    let handle = files.sftp.open_file(path).await?;
    if attrs.size == 0 && !files.sftp.read(&handle, 0).await?.is_empty() {
        // As those in /proc.
        let why = "this file doesn't say how long it is: read it in a shell";
        return Err(err("files_failed", why));
    }
    // Nobody to tell if it is closed: `read` ends then.
    let _ = io.output.opened().await;
    let head = format!("{}\n", json!({"size": attrs.size}));
    let _ = io.output.data(head.as_bytes()).await;
    let mut offset = 0;
    // Exactly the size that was given, also of a log that grows meanwhile.
    while offset < attrs.size {
        let mut bytes = files.sftp.read(&handle, offset).await?;
        if bytes.is_empty() {
            return Err(err("files_failed", "the file became shorter"));
        }
        bytes.truncate((attrs.size - offset).min(sftp::BLOCK as u64) as usize);
        offset += bytes.len() as u64;
        let _ = io.output.data(&bytes).await;
    }
    Ok(())
}

async fn receive_file(ctx: &Arc<Ctx>, args: Value, mut io: StreamIo) -> Result<()> {
    let args: WriteArgs = parse(args)?;
    let path = check(&args.path)?;
    let mut files = Files::open(ctx, &args.of).await?;
    let mut target = path.as_bytes().to_vec();
    let mut old = files.sftp.find(&target).await?;
    if old.is_some() && !args.overwrite {
        return Err(exists());
    }
    if old.is_some_and(|old| old.is_link()) {
        // Replace the file, not the link to it.
        let resolved = timeout(OP_TIMEOUT, files.sftp.resolve(&target)).await;
        target =
            resolved.map_err(|_| err("files_failed", "the link took too long to follow"))??;
        old = Some(files.sftp.lstat(&target).await?);
    }
    if old.is_some_and(|old| !old.is_file()) {
        return Err(not_a_file());
    }
    let slash = target.iter().rposition(|b| *b == b'/');
    let folder = &target[..slash.map_or(0, |at| at + 1)];
    let temporary = join(folder, temporary_name().as_bytes());

    let written = async {
        let handle = files.sftp.create_file(&temporary).await?;
        let _ = io.output.opened().await;
        let mut offset = 0;
        while offset < args.size {
            let bytes = match io.input.recv().await {
                Some(Input::Data(bytes)) => bytes,
                Some(Input::Resize { .. }) => continue,
                None => return Err(err("files_failed", "the upload was cut off")),
            };
            if bytes.len() as u64 > args.size - offset {
                return Err(err("bad_args", "more bytes than the size"));
            }
            files.sftp.write(&handle, offset, &bytes).await?;
            offset += bytes.len() as u64;
            let taken = (bytes.len() as u32).to_be_bytes();
            let _ = io.output.data(&taken).await;
        }
        // The owner first: changing it can clear mode bits.
        let mode = if let Some(old) = old {
            files.sftp.set_owner(&handle, old.uid, old.gid).await?;
            old.mode
        } else {
            if let Some((uid, gid)) = files.folder_owner(path).await {
                let _ = files.sftp.set_owner(&handle, uid, gid).await;
            }
            0o644
        };
        files.sftp.set_mode(&handle, mode).await?;
        if files.on_host() {
            files.sftp.sync(&handle).await?;
        }
        files.sftp.close(handle).await?;
        if old.is_some() {
            let replaced = files.sftp.replace(&temporary, &target).await;
            replaced.map_err(not_replaced)?;
        } else {
            if files.sftp.find(&target).await?.is_some() {
                return Err(exists());
            }
            files.sftp.rename(&temporary, &target).await?;
        }
        Ok(())
    }
    .await;
    if written.is_err() {
        clean_up(ctx.clone(), args.of, files, temporary).await;
    }
    written
}

/// Delete the temporary file of an upload that failed.
async fn clean_up(ctx: Arc<Ctx>, of: Of, mut files: Files, path: Vec<u8>) {
    let work = async move {
        if !files.sftp.is_broken() {
            // Not there if it couldn't be made.
            let _ = files.sftp.remove_file(&path).await;
        }
        if files.sftp.is_broken() {
            // Over a new connection. If that fails too, the file stays.
            if let Ok(mut files) = Files::open(&ctx, &of).await {
                let _ = files.sftp.remove_file(&path).await;
            }
        }
    };
    let _ = timeout(CLEAN_UP_WAIT, tokio::spawn(work)).await;
}

/// Hidden, and used by no other upload.
fn temporary_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let count = NEXT.fetch_add(1, Ordering::Relaxed);
    format!(".incus-ui-{:x}-{count:x}.part", now.as_nanos())
}

/// Where the host's file server is, or `None` to have no host files.
pub type SftpServer = Option<PathBuf>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_absolute_and_plain() {
        for (path, want) in [
            ("/", "/"),
            ("//", "/"),
            ("/etc/", "/etc"),
            ("/a b/..c/.d", "/a b/..c/.d"),
        ] {
            assert_eq!(check(path).unwrap(), want, "{path}");
        }
        let long = format!("/{}", "x".repeat(MAX_PATH));
        for path in ["", "etc", "/a/../b", "/..", "/./a", "/a\0b", &long] {
            assert_eq!(check(path).unwrap_err().code, "bad_args", "{path}");
        }
    }

    /// Here and not against a file server, which would do it if this failed.
    #[test]
    fn the_root_is_never_deleted() {
        for path in ["/", "//", "///", "", "/.", "/..", "/a/..", "/./"] {
            assert_eq!(check_removable(path).unwrap_err().code, "bad_args");
        }
        assert_eq!(check_removable("/a/").unwrap(), "/a");
    }

    #[test]
    fn a_path_is_a_folder_and_a_name() {
        assert_eq!(split("/a"), Some(("/", "a")));
        assert_eq!(split("/a/b"), Some(("/a", "b")));
        assert_eq!(split("/"), None);
    }

    /// A file server that answers each request's type and body with `answer`:
    /// the type of a reply and its rest, or nothing at all.
    fn server(answer: impl Fn(u8, &[u8]) -> Option<(u8, Vec<u8>)> + Send + 'static) -> Files {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (ours, mut theirs) = tokio::io::duplex(1 << 20);
        tokio::spawn(async move {
            while let Ok(len) = theirs.read_u32().await {
                let mut packet = vec![0; len as usize];
                theirs.read_exact(&mut packet).await.unwrap();
                let (id, body) = packet[1..].split_at(4);
                let Some((kind, rest)) = answer(packet[0], body) else {
                    continue;
                };
                let mut reply = (rest.len() as u32 + 5).to_be_bytes().to_vec();
                reply.push(kind);
                reply.extend(id);
                reply.extend(rest);
                if theirs.write_all(&reply).await.is_err() {
                    return;
                }
            }
        });
        Files {
            sftp: Sftp::on(ours),
            _server: None,
        }
    }

    fn text(bytes: &[u8]) -> Vec<u8> {
        let mut all = (bytes.len() as u32).to_be_bytes().to_vec();
        all.extend(bytes);
        all
    }

    /// Attributes with only a mode.
    fn mode(mode: u32) -> Vec<u8> {
        [4, mode].map(u32::to_be_bytes).concat()
    }

    fn names(entries: impl IntoIterator<Item = (Vec<u8>, u32)>) -> (u8, Vec<u8>) {
        let entries: Vec<_> = entries.into_iter().collect();
        let mut all = (entries.len() as u32).to_be_bytes().to_vec();
        for (name, m) in entries {
            all.extend([text(&name), text(b""), mode(m)].concat());
        }
        (104, all)
    }

    fn status(code: u32) -> (u8, Vec<u8>) {
        (101, [&code.to_be_bytes()[..], &text(b"")].concat())
    }

    const CLOSE: u8 = 4;
    const OPENDIR: u8 = 11;
    const READDIR: u8 = 12;
    const REMOVE: u8 = 13;
    const RMDIR: u8 = 15;
    const READLINK: u8 = 19;
    const LINK: u32 = 0o120777;
    const FOLDER: u32 = 0o040755;

    /// In a VM the guest's root says what the file server answers.
    #[tokio::test]
    async fn long_answers_do_not_fill_the_memory() {
        let listed = std::sync::atomic::AtomicBool::new(false);
        let mut files = server(move |kind, _| {
            Some(match kind {
                OPENDIR => (102, text(b"h")),
                READDIR if !listed.swap(true, Ordering::Relaxed) => {
                    names((0..100).map(|i| (format!("{i}").into_bytes(), LINK)))
                }
                READDIR => status(1),
                READLINK => {
                    let target = vec![0xff; 900_000];
                    (104, [&1u32.to_be_bytes()[..], &text(&target)].concat())
                }
                CLOSE => status(0),
                _ => (105, mode(LINK)),
            })
        });
        let list = files.list("/x").await.unwrap();
        assert_eq!(list["entries"].as_array().unwrap().len(), 100);
        let len = list.to_string().len();
        assert!(len < 1 << 20, "{len} bytes");
    }

    #[tokio::test]
    async fn long_names_cut_the_list() {
        let mut files = server(|kind, _| {
            Some(match kind {
                OPENDIR => (102, text(b"h")),
                READDIR => names((0..200).map(|_| (vec![b'x'; 1000], 0o100644))),
                _ => status(0),
            })
        });
        let list = files.list("/x").await.unwrap();
        assert_eq!(list["truncated"], true);
        assert!(list.to_string().len() < 4 << 20);
        assert!(list["entries"].as_array().unwrap().len() > 1000);

        let mut files = server(|kind, _| {
            Some(match kind {
                OPENDIR => (102, text(b"h")),
                _ => names([(vec![b'x'; 5000], 0o100644)]),
            })
        });
        assert_eq!(files.list("/x").await.unwrap_err().code, "files_failed");
    }

    /// Each folder has more folders, for ever.
    #[tokio::test]
    async fn deleting_an_endless_tree_ends() {
        let listed = std::sync::atomic::AtomicBool::new(false);
        let mut files = server(move |kind, _| {
            Some(match kind {
                OPENDIR => (102, text(b"h")),
                READDIR if !listed.fetch_xor(true, Ordering::Relaxed) => {
                    names((0..10_000).map(|i| (format!("{i:040}").into_bytes(), FOLDER)))
                }
                READDIR => status(1),
                CLOSE => status(0),
                _ => (105, mode(FOLDER)),
            })
        });
        let error = files.remove("/x", true).await.unwrap_err();
        assert_eq!(error.code, "files_failed");
        assert!(error.message.contains("too many"), "{}", error.message);
    }

    /// Each folder has one more. The paths of all of them are kept until the last
    /// one is empty.
    #[tokio::test]
    async fn a_chain_of_folders_is_deleted_unless_its_path_is_too_long() {
        // The last of 50 is empty, or this could fill the memory if it fails.
        for (name, want, failure) in [(10, 51, None), (1024, 4, Some("too long"))] {
            let opened = Arc::new(AtomicU64::new(0));
            let listed = std::sync::atomic::AtomicBool::new(false);
            let count = opened.clone();
            let mut files = server(move |kind, _| {
                Some(match kind {
                    OPENDIR => {
                        count.fetch_add(1, Ordering::Relaxed);
                        (102, text(b"h"))
                    }
                    READDIR if count.load(Ordering::Relaxed) > 50 => status(1),
                    READDIR if !listed.fetch_xor(true, Ordering::Relaxed) => {
                        names([(vec![b'x'; name], FOLDER)])
                    }
                    READDIR => status(1),
                    CLOSE | RMDIR => status(0),
                    _ => (105, mode(FOLDER)),
                })
            });
            let removed = files.remove("/x", true).await;
            assert_eq!(opened.load(Ordering::Relaxed), want, "{name}");
            match failure {
                None => removed.unwrap(),
                Some(part) => {
                    let error = removed.unwrap_err();
                    assert_eq!(error.code, "files_failed");
                    assert!(error.message.contains(part), "{}", error.message);
                }
            }
        }
    }

    /// The reason is at the end, after paths that can be long.
    #[tokio::test]
    async fn a_long_error_is_cut_at_its_start() {
        let mut said = vec![0xff; 900_000];
        said.extend("é: device or resource busy".bytes());
        let mut files = server(move |kind, _| {
            Some(match kind {
                REMOVE => (101, [&4u32.to_be_bytes()[..], &text(&said)].concat()),
                _ => (105, mode(0o100644)),
            })
        });
        let error = files.remove("/x", false).await.unwrap_err();
        assert_eq!(error.message.chars().count(), 300);
        assert!(
            error
                .message
                .ends_with("\u{fffd}é: device or resource busy")
        );
    }

    /// On a slow disk that takes a while for a very large one.
    #[tokio::test(start_paused = true)]
    async fn deleting_a_file_may_take_longer() {
        let mut files = server(|kind, _| (kind != REMOVE).then(|| (105, mode(0o100644))));
        let start = tokio::time::Instant::now();
        files.remove("/x", false).await.unwrap_err();
        assert_eq!(start.elapsed(), Duration::from_secs(100));
    }

    /// It would only wait for one more answer that never comes.
    #[tokio::test(start_paused = true)]
    async fn the_cleanup_leaves_a_broken_connection_alone() {
        let mut files = server(|_, _| None);
        let start = tokio::time::Instant::now();
        files.sftp.stat(b"/x").await.unwrap_err();
        assert_eq!(start.elapsed(), Duration::from_secs(35));
        clean_up(
            crate::streams::tests::ctx(),
            Of::default(),
            files,
            b"/x".to_vec(),
        )
        .await;
        assert_eq!(start.elapsed(), Duration::from_secs(35));
    }

    /// The hub would give up before it has the reason.
    #[tokio::test(start_paused = true)]
    async fn an_error_does_not_wait_long_for_the_cleanup() {
        let asked = Arc::new(AtomicU64::new(0));
        let count = asked.clone();
        let files = server(move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            None
        });
        let start = tokio::time::Instant::now();
        clean_up(
            crate::streams::tests::ctx(),
            Of::default(),
            files,
            b"/x".to_vec(),
        )
        .await;
        assert_eq!(asked.load(Ordering::Relaxed), 1);
        assert_eq!(start.elapsed(), CLEAN_UP_WAIT);
    }

    /// Else each request of the hub would stay, until there is no room for others.
    #[tokio::test(start_paused = true)]
    async fn a_server_that_hangs_is_given_up() {
        let mut files = server(|_, _| None);
        let end = timeout(Duration::from_secs(300), files.list("/x")).await;
        let error = end.expect("it still waits").unwrap_err();
        assert_eq!(error.code, "files_failed");
    }

    #[tokio::test(start_paused = true)]
    async fn an_op_has_a_limit() {
        let end = within("files.list", std::future::pending::<Result<Value>>());
        let end = timeout(Duration::from_secs(45), end).await;
        assert_eq!(
            end.expect("longer than the hub waits").unwrap_err().code,
            "files_failed"
        );
    }

    /// A file that is a mount of its own, as `/etc/hosts` in an OCI container.
    #[test]
    fn a_mounted_file_says_why_it_cannot_be_replaced() {
        for (said, code, part) in [
            (
                "rename a b: device or resource busy",
                "files_failed",
                "mounted",
            ),
            ("no space left on device", "files_failed", "no space"),
        ] {
            let error = not_replaced(sftp::Error::Failed(said.to_owned()));
            assert_eq!(error.code, code);
            assert!(error.message.contains(part), "{}", error.message);
        }
    }
}
