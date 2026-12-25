//! A small SFTP client (version 3): what the file explorer needs, one request
//! at a time. It talks to Incus's server for instances and to OpenSSH's for
//! the host.

use std::io;
use std::time::Duration;

use protocol::RpcError;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::timeout;

use crate::incus::err;

/// The most bytes in one read or write: every server takes this many.
pub const BLOCK: usize = 32 << 10;
/// Larger packets than any server sends for our requests.
const MAX_PACKET: usize = 1 << 20;

// In a VM the guest's root says what the file server answers, so nothing it
// sends may be as long as it likes, or never come.

/// The longest name and link target in bytes: more than Linux has.
const MAX_NAME: usize = 1024;
const MAX_TARGET: usize = 4096;
/// Characters kept of an error's text.
const MAX_REASON: usize = 300;
/// For the answer to one request.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(35);
/// For all of a large file to get to a slow disk, or to be deleted from it. The
/// hub waits a bit longer.
const DISK_TIMEOUT: Duration = Duration::from_secs(100);

/// As many as Linux follows.
const MAX_LINKS: usize = 40;

const INIT: u8 = 1;
const VERSION: u8 = 2;
const OPEN: u8 = 3;
const CLOSE: u8 = 4;
const READ: u8 = 5;
const WRITE: u8 = 6;
const LSTAT: u8 = 7;
const SETSTAT: u8 = 9;
const FSETSTAT: u8 = 10;
const OPENDIR: u8 = 11;
const READDIR: u8 = 12;
const REMOVE: u8 = 13;
const MKDIR: u8 = 14;
const RMDIR: u8 = 15;
const STAT: u8 = 17;
const RENAME: u8 = 18;
const READLINK: u8 = 19;
const EXTENDED: u8 = 200;
const STATUS: u8 = 101;
const HANDLE: u8 = 102;
const DATA: u8 = 103;
const NAME: u8 = 104;
const ATTRS: u8 = 105;

const ATTR_SIZE: u32 = 1;
const ATTR_OWNER: u32 = 2;
const ATTR_MODE: u32 = 4;
const ATTR_TIMES: u32 = 8;
const ATTR_EXTENDED: u32 = 0x8000_0000;

const FOR_READING: u32 = 1;
/// Write, create, and fail if it is there already.
const NEW_FILE: u32 = 2 | 8 | 0x20;

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Why a request failed.
#[derive(Debug)]
pub enum Error {
    NotFound,
    Denied,
    /// Anything else the server said.
    Failed(String),
    /// The server or the connection to it is gone, or it talks nonsense.
    Broken(String),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Broken(e.to_string())
    }
}

impl From<Error> for RpcError {
    fn from(e: Error) -> RpcError {
        match e {
            Error::NotFound => err("not_found", "no such file or folder"),
            Error::Denied => err("denied", "permission denied"),
            Error::Failed(text) => err("files_failed", text),
            Error::Broken(text) => err("files_failed", format!("the file server ended: {text}")),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Attrs {
    pub size: u64,
    pub uid: u32,
    pub gid: u32,
    /// With the file type, as `st_mode` has it.
    pub mode: u32,
    pub modified: u32,
}

impl Attrs {
    fn format(&self) -> u32 {
        self.mode & 0o170000
    }
    pub fn is_folder(&self) -> bool {
        self.format() == 0o040000
    }
    pub fn is_file(&self) -> bool {
        self.format() == 0o100000
    }
    pub fn is_link(&self) -> bool {
        self.format() == 0o120000
    }
}

pub struct Handle(Vec<u8>);

pub struct Sftp {
    io: Box<dyn Io>,
    next_id: u32,
    /// An answer is missing or belongs to nothing.
    broken: bool,
}

/// The rest of a packet.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (head, rest) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| Error::Broken("a short packet".to_owned()))?;
        self.0 = rest;
        Ok(head)
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_be_bytes(
            self.take(4)?.try_into().expect("4 bytes"),
        ))
    }
    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_be_bytes(
            self.take(8)?.try_into().expect("8 bytes"),
        ))
    }
    fn bytes(&mut self) -> Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn attrs(&mut self) -> Result<Attrs> {
        let flags = self.u32()?;
        let mut attrs = Attrs::default();
        if flags & ATTR_SIZE != 0 {
            attrs.size = self.u64()?;
        }
        if flags & ATTR_OWNER != 0 {
            attrs.uid = self.u32()?;
            attrs.gid = self.u32()?;
        }
        if flags & ATTR_MODE != 0 {
            attrs.mode = self.u32()?;
        }
        if flags & ATTR_TIMES != 0 {
            self.u32()?;
            attrs.modified = self.u32()?;
        }
        if flags & ATTR_EXTENDED != 0 {
            for _ in 0..self.u32()? {
                self.bytes()?;
                self.bytes()?;
            }
        }
        Ok(attrs)
    }
}

fn put(packet: &mut Vec<u8>, bytes: &[u8]) {
    packet.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    packet.extend_from_slice(bytes);
}

/// The rest of an answer, if it has the type `want`.
fn wanted(want: u8, answer: Option<(u8, Vec<u8>)>) -> Result<Vec<u8>> {
    match answer {
        Some((got, reply)) if got == want => Ok(reply),
        _ => Err(Error::Broken("an unexpected answer".to_owned())),
    }
}

impl Sftp {
    /// Without the greeting.
    pub(crate) fn on(io: impl Io + 'static) -> Sftp {
        Sftp {
            io: Box::new(io),
            next_id: 1,
            broken: false,
        }
    }

    pub async fn start(io: impl Io + 'static) -> Result<Sftp> {
        let mut sftp = Self::on(io);
        sftp.send(INIT, &3u32.to_be_bytes()).await?;
        let (kind, _) = sftp.receive().await?;
        if kind != VERSION {
            return Err(Error::Broken("it doesn't speak SFTP".to_owned()));
        }
        Ok(sftp)
    }

    async fn send(&mut self, kind: u8, body: &[u8]) -> Result<()> {
        let mut packet = Vec::with_capacity(body.len() + 5);
        packet.extend_from_slice(&(body.len() as u32 + 1).to_be_bytes());
        packet.push(kind);
        packet.extend_from_slice(body);
        self.io.write_all(&packet).await?;
        self.io.flush().await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<(u8, Vec<u8>)> {
        let len = self.io.read_u32().await? as usize;
        if len == 0 || len > MAX_PACKET {
            return Err(Error::Broken(format!("a packet of {len} bytes")));
        }
        let kind = self.io.read_u8().await?;
        let mut body = vec![0; len - 1];
        self.io.read_exact(&mut body).await?;
        Ok((kind, body))
    }

    /// Send a request and give the reply without its id. A status other than
    /// OK is an error; `None` is the end of a file or folder.
    async fn ask(&mut self, kind: u8, parts: &[u8]) -> Result<Option<(u8, Vec<u8>)>> {
        self.ask_within(ANSWER_TIMEOUT, kind, parts).await
    }

    /// Whether the connection is of no use any more.
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    /// [`Self::ask`]. The connection is of no use after a timeout.
    async fn ask_within(
        &mut self,
        limit: Duration,
        kind: u8,
        parts: &[u8],
    ) -> Result<Option<(u8, Vec<u8>)>> {
        // Until the answer is here.
        self.broken = true;
        let id = self.next_id;
        self.next_id = id.wrapping_add(1);
        let mut body = id.to_be_bytes().to_vec();
        body.extend_from_slice(parts);
        let answer = timeout(limit, async {
            self.send(kind, &body).await?;
            self.receive().await
        });
        let (kind, mut reply) = answer
            .await
            .map_err(|_| Error::Broken("it didn't answer in time".to_owned()))??;
        if reply.len() < 4 || reply[..4] != id.to_be_bytes() {
            return Err(Error::Broken("an answer to nothing".to_owned()));
        }
        self.broken = false;
        reply.drain(..4);
        if kind != STATUS {
            return Ok(Some((kind, reply)));
        }
        let mut status = Reader(&reply);
        match status.u32()? {
            0 => Ok(Some((STATUS, Vec::new()))),
            1 => Ok(None),
            2 => Err(Error::NotFound),
            3 => Err(Error::Denied),
            code => {
                let text = status.bytes().unwrap_or_default();
                let text = String::from_utf8_lossy(text);
                // Its end, as Go puts the reason after the paths.
                let cut = text.char_indices().rev().nth(MAX_REASON - 1);
                let text = &text[cut.map_or(0, |(at, _)| at)..];
                Err(Error::Failed(match text {
                    "" => format!("the file server answered with error {code}"),
                    // All that OpenSSH says about most errors.
                    "Failure" => "the file server refused it without a reason: the disk may \
                                  be full or read-only, or it leads to another disk"
                        .to_owned(),
                    _ => text.to_owned(),
                }))
            }
        }
    }

    async fn expect(&mut self, want: u8, kind: u8, parts: &[u8]) -> Result<Vec<u8>> {
        wanted(want, self.ask(kind, parts).await?)
    }

    async fn path(&mut self, want: u8, kind: u8, path: &[u8]) -> Result<Vec<u8>> {
        let mut parts = Vec::new();
        put(&mut parts, path);
        self.expect(want, kind, &parts).await
    }

    /// Of what a link points to.
    pub async fn stat(&mut self, path: &[u8]) -> Result<Attrs> {
        Reader(&self.path(ATTRS, STAT, path).await?).attrs()
    }

    /// Of a link itself.
    pub async fn lstat(&mut self, path: &[u8]) -> Result<Attrs> {
        Reader(&self.path(ATTRS, LSTAT, path).await?).attrs()
    }

    /// [`Self::lstat`], or `None` if there is nothing.
    pub async fn find(&mut self, path: &[u8]) -> Result<Option<Attrs>> {
        match self.lstat(path).await {
            Ok(attrs) => Ok(Some(attrs)),
            Err(Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn read_link(&mut self, path: &[u8]) -> Result<Vec<u8>> {
        let reply = self.path(NAME, READLINK, path).await?;
        let mut reply = Reader(&reply);
        if reply.u32()? != 1 {
            return Err(Error::Broken("not one name".to_owned()));
        }
        let target = reply.bytes()?;
        if target.len() > MAX_TARGET {
            return Err(Error::Failed("a link that is too long".to_owned()));
        }
        Ok(target.to_vec())
    }

    /// `path` without links. REALPATH won't do: Incus's server leaves them in.
    pub async fn resolve(&mut self, path: &[u8]) -> Result<Vec<u8>> {
        let parts = |path: &[u8]| -> Vec<Vec<u8>> {
            path.split(|b| *b == b'/')
                .rev()
                .map(<[u8]>::to_vec)
                .collect()
        };
        // Without a `/` at the end, so empty for `/`.
        let mut done = Vec::new();
        let mut left = parts(path);
        let mut links = 0;
        while let Some(part) = left.pop() {
            match part.as_slice() {
                b"" | b"." => continue,
                b".." => {
                    done.truncate(done.iter().rposition(|b| *b == b'/').unwrap_or(0));
                    continue;
                }
                _ => {}
            }
            let folder = done.len();
            done.push(b'/');
            done.extend_from_slice(&part);
            if !self.lstat(&done).await?.is_link() {
                continue;
            }
            links += 1;
            if links > MAX_LINKS {
                return Err(Error::Failed("too many links".to_owned()));
            }
            let target = self.read_link(&done).await?;
            done.truncate(if target.starts_with(b"/") { 0 } else { folder });
            left.extend(parts(&target));
        }
        if done.is_empty() {
            done.push(b'/');
        }
        Ok(done)
    }

    /// Of an open file: a path could meanwhile lead to another one.
    pub async fn set_mode(&mut self, handle: &Handle, mode: u32) -> Result<()> {
        self.set(handle, &[ATTR_MODE, mode & 0o7777]).await
    }

    /// Of an open file, as [`Self::set_mode`].
    pub async fn set_owner(&mut self, handle: &Handle, uid: u32, gid: u32) -> Result<()> {
        self.set(handle, &[ATTR_OWNER, uid, gid]).await
    }

    async fn set(&mut self, handle: &Handle, attrs: &[u32]) -> Result<()> {
        let mut parts = Vec::new();
        put(&mut parts, &handle.0);
        parts.extend(attrs.iter().flat_map(|n| n.to_be_bytes()));
        self.expect(STATUS, FSETSTAT, &parts).await.map(drop)
    }

    /// By path, following links.
    pub async fn set_path_owner(&mut self, path: &[u8], uid: u32, gid: u32) -> Result<()> {
        let mut parts = Vec::new();
        put(&mut parts, path);
        parts.extend([ATTR_OWNER, uid, gid].iter().flat_map(|n| n.to_be_bytes()));
        self.expect(STATUS, SETSTAT, &parts).await.map(drop)
    }

    /// By path, not following a link there. Only OpenSSH's server has it.
    pub async fn set_link_owner(&mut self, path: &[u8], uid: u32, gid: u32) -> Result<()> {
        let mut parts = Vec::new();
        put(&mut parts, b"lsetstat@openssh.com");
        put(&mut parts, path);
        parts.extend([ATTR_OWNER, uid, gid].iter().flat_map(|n| n.to_be_bytes()));
        self.expect(STATUS, EXTENDED, &parts).await.map(drop)
    }

    /// Wait until what was written is on the disk. Only OpenSSH's server has it.
    pub async fn sync(&mut self, handle: &Handle) -> Result<()> {
        let mut parts = Vec::new();
        put(&mut parts, b"fsync@openssh.com");
        put(&mut parts, &handle.0);
        let answer = self.ask_within(DISK_TIMEOUT, EXTENDED, &parts).await?;
        wanted(STATUS, answer).map(drop)
    }

    pub async fn open_folder(&mut self, path: &[u8]) -> Result<Handle> {
        let reply = self.path(HANDLE, OPENDIR, path).await?;
        Ok(Handle(Reader(&reply).bytes()?.to_vec()))
    }

    /// Some more of the folder's entries, without `.` and `..`, or `None` at
    /// the end. Links aren't followed.
    pub async fn read_folder(&mut self, handle: &Handle) -> Result<Option<Vec<(Vec<u8>, Attrs)>>> {
        let mut parts = Vec::new();
        put(&mut parts, &handle.0);
        let Some((kind, reply)) = self.ask(READDIR, &parts).await? else {
            return Ok(None);
        };
        if kind != NAME {
            return Err(Error::Broken("an unexpected answer".to_owned()));
        }
        let mut reply = Reader(&reply);
        let mut entries = Vec::new();
        for _ in 0..reply.u32()? {
            let name = reply.bytes()?;
            if name.len() > MAX_NAME {
                let text = format!("a name of {} bytes", name.len());
                return Err(Error::Broken(text));
            }
            let name = name.to_vec();
            reply.bytes()?;
            let attrs = reply.attrs()?;
            // A name with a `/` would be a path to somewhere else.
            if name != b"." && name != b".." && !name.is_empty() && !name.contains(&b'/') {
                entries.push((name, attrs));
            }
        }
        Ok(Some(entries))
    }

    async fn open(&mut self, path: &[u8], flags: u32, attrs: &[u32]) -> Result<Handle> {
        let mut parts = Vec::new();
        put(&mut parts, path);
        parts.extend_from_slice(&flags.to_be_bytes());
        for number in attrs {
            parts.extend_from_slice(&number.to_be_bytes());
        }
        let reply = self.expect(HANDLE, OPEN, &parts).await?;
        Ok(Handle(Reader(&reply).bytes()?.to_vec()))
    }

    pub async fn open_file(&mut self, path: &[u8]) -> Result<Handle> {
        self.open(path, FOR_READING, &[0]).await
    }

    /// Make a file that only its owner can read, for writing.
    pub async fn create_file(&mut self, path: &[u8]) -> Result<Handle> {
        self.open(path, NEW_FILE, &[ATTR_MODE, 0o600]).await
    }

    /// At most [`BLOCK`] bytes at `offset`; empty at the end.
    pub async fn read(&mut self, handle: &Handle, offset: u64) -> Result<Vec<u8>> {
        let mut parts = Vec::new();
        put(&mut parts, &handle.0);
        parts.extend_from_slice(&offset.to_be_bytes());
        parts.extend_from_slice(&(BLOCK as u32).to_be_bytes());
        match self.ask(READ, &parts).await? {
            None => Ok(Vec::new()),
            Some((DATA, reply)) => Ok(Reader(&reply).bytes()?.to_vec()),
            Some(_) => Err(Error::Broken("an unexpected answer".to_owned())),
        }
    }

    pub async fn write(&mut self, handle: &Handle, mut offset: u64, bytes: &[u8]) -> Result<()> {
        for block in bytes.chunks(BLOCK) {
            let mut parts = Vec::with_capacity(block.len() + 64);
            put(&mut parts, &handle.0);
            parts.extend_from_slice(&offset.to_be_bytes());
            put(&mut parts, block);
            self.expect(STATUS, WRITE, &parts).await?;
            offset += block.len() as u64;
        }
        Ok(())
    }

    /// An error can mean that what was written is lost.
    pub async fn close(&mut self, handle: Handle) -> Result<()> {
        self.path(STATUS, CLOSE, &handle.0).await.map(drop)
    }

    pub async fn make_folder(&mut self, path: &[u8]) -> Result<()> {
        let mut parts = Vec::new();
        put(&mut parts, path);
        parts.extend_from_slice(&0u32.to_be_bytes());
        self.expect(STATUS, MKDIR, &parts).await.map(drop)
    }

    pub async fn remove_file(&mut self, path: &[u8]) -> Result<()> {
        let mut parts = Vec::new();
        put(&mut parts, path);
        let answer = self.ask_within(DISK_TIMEOUT, REMOVE, &parts).await?;
        wanted(STATUS, answer).map(drop)
    }

    pub async fn remove_folder(&mut self, path: &[u8]) -> Result<()> {
        self.path(STATUS, RMDIR, path).await.map(drop)
    }

    /// Whether this replaces a file at `to` depends on the server.
    pub async fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<()> {
        let mut parts = Vec::new();
        put(&mut parts, from);
        put(&mut parts, to);
        self.expect(STATUS, RENAME, &parts).await.map(drop)
    }

    /// Replaces a file at `to`, in one step.
    pub async fn replace(&mut self, from: &[u8], to: &[u8]) -> Result<()> {
        let mut parts = Vec::new();
        put(&mut parts, b"posix-rename@openssh.com");
        put(&mut parts, from);
        put(&mut parts, to);
        self.expect(STATUS, EXTENDED, &parts).await.map(drop)
    }
}
