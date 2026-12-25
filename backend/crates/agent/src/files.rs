//! The file explorer's side on the host: folders and files of an instance
//! (through Incus's SFTP) or of the host itself (through OpenSSH's
//! `sftp-server`). Paths and contents are never logged.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::{Child, Command};
use tokio::time::timeout;

use crate::incus::{Incus, err, parse, plain_name};
use crate::link::Ctx;
use crate::sftp::{self, Attrs, Sftp};
use crate::streams::{Input, StreamEnd, StreamIo};

/// Entries of a folder that are given; the rest is left out.
pub const MAX_ENTRIES: usize = 5000;
const MAX_PATH: usize = 4096;
/// Deeper folders than this aren't deleted: far more than any path can have.
const MAX_DEPTH: usize = 2048;
/// Bytes of names in one folder that is deleted, so that a server that never
/// comes to an end can't fill the memory.
const MAX_NAMES: usize = 64 << 20;
/// Starting Incus's file server for a stopped instance mounts its disk.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

type Result<T> = std::result::Result<T, RpcError>;

#[derive(Deserialize)]
struct PathArgs {
    /// Without it, the host.
    instance: Option<String>,
    path: String,
    #[serde(default)]
    recursive: bool,
}

#[derive(Deserialize)]
struct MoveArgs {
    instance: Option<String>,
    path: String,
    to: String,
}

#[derive(Deserialize)]
struct WriteArgs {
    instance: Option<String>,
    path: String,
    size: u64,
    overwrite: bool,
}

/// `files.list`, `files.mkdir`, `files.move` and `files.remove`.
pub async fn handle(ctx: &Ctx, op: &str, args: Value) -> Result<Value> {
    match op {
        "files.list" => {
            let args: PathArgs = parse(args)?;
            let path = check(&args.path)?;
            let mut files = Files::open(ctx, args.instance.as_deref()).await?;
            files.list(path).await
        }
        "files.mkdir" => {
            let args: PathArgs = parse(args)?;
            let path = check(&args.path)?;
            let mut files = Files::open(ctx, args.instance.as_deref()).await?;
            files.make_folder(path).await.map(|()| Value::Null)
        }
        "files.move" => {
            let args: MoveArgs = parse(args)?;
            let (from, to) = (check(&args.path)?, check(&args.to)?);
            let mut files = Files::open(ctx, args.instance.as_deref()).await?;
            files.rename(from, to).await.map(|()| Value::Null)
        }
        "files.remove" => {
            let args: PathArgs = parse(args)?;
            // Before there is any connection that could delete something.
            let path = check_removable(&args.path)?;
            let mut files = Files::open(ctx, args.instance.as_deref()).await?;
            files
                .remove(path, args.recursive)
                .await
                .map(|()| Value::Null)
        }
        _ => Err(err("unknown_op", format!("unknown op {op:?}"))),
    }
}

/// Stream kind `files.read {instance?, path}`: `{"size": n}` and a line feed,
/// then the file.
pub async fn read(ctx: &Ctx, args: Value, io: StreamIo) -> StreamEnd {
    tokio::select! {
        biased;
        () = io.output.closed() => StreamEnd::default(),
        sent = send_file(ctx, args, &io) => ended(sent),
    }
}

/// Stream kind `files.write {instance?, path, size, overwrite}`: takes `size`
/// bytes and answers each piece with its length as a big-endian `u32`. The file
/// is there under its name only once all has come.
pub async fn write(ctx: &Ctx, args: Value, io: StreamIo) -> StreamEnd {
    // Not dropped when the stream is closed: it has to clean up.
    ended(receive_file(ctx, args, io).await)
}

fn ended(result: Result<()>) -> StreamEnd {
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
    async fn open(ctx: &Ctx, instance: Option<&str>) -> Result<Files> {
        let open = async {
            match instance {
                Some(name) => Self::instance(&ctx.incus, name).await,
                None => Self::host(ctx.sftp_server.as_deref()).await,
            }
        };
        timeout(CONNECT_TIMEOUT, open)
            .await
            .map_err(|_| err("files_failed", "the file server didn't start in time"))?
    }

    async fn instance(incus: &Incus, name: &str) -> Result<Files> {
        if !plain_name(name) {
            return Err(err("bad_args", "bad instance name"));
        }
        let socket = incus
            .upgrade(&format!("/1.0/instances/{name}/sftp"), "sftp")
            .await?;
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
        while let Some(more) = self.sftp.read_folder(&handle).await? {
            found.extend(more);
            if found.len() > MAX_ENTRIES {
                break;
            }
        }
        self.sftp.close(handle).await?;
        let truncated = found.len() > MAX_ENTRIES;
        found.truncate(MAX_ENTRIES);
        let mut entries = Vec::with_capacity(found.len());
        for (name, attrs) in found {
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
        // The folder on top is emptied first, then those under it.
        let mut folders = vec![(path, false)];
        while let Some((path, emptied)) = folders.pop() {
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
            let mut names = 0;
            while let Some(more) = self.sftp.read_folder(&handle).await? {
                names += more.iter().map(|(name, _)| name.len()).sum::<usize>();
                if names > MAX_NAMES {
                    return Err(err("files_failed", "a folder has too many entries"));
                }
                entries.extend(more);
            }
            self.sftp.close(handle).await?;
            let depth = path.iter().filter(|b| **b == b'/').count();
            if depth > MAX_DEPTH {
                return Err(err("files_failed", "the folders are nested too deep"));
            }
            folders.push((path.clone(), true));
            for (name, attrs) in entries {
                let entry = join(&path, &name);
                if attrs.is_folder() {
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
    let mut files = Files::open(ctx, args.instance.as_deref()).await?;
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

async fn receive_file(ctx: &Ctx, args: Value, mut io: StreamIo) -> Result<()> {
    let args: WriteArgs = parse(args)?;
    let path = check(&args.path)?;
    let mut files = Files::open(ctx, args.instance.as_deref()).await?;
    let mut target = path.as_bytes().to_vec();
    let mut old = files.sftp.find(&target).await?;
    if old.is_some() && !args.overwrite {
        return Err(exists());
    }
    if old.is_some_and(|old| old.is_link()) {
        // Replace the file, not the link to it.
        target = files.sftp.resolve(&target).await?;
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
            files.sftp.replace(&temporary, &target).await?;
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
        // Not there if it couldn't be made.
        let _ = files.sftp.remove_file(&temporary).await;
    }
    written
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
}
