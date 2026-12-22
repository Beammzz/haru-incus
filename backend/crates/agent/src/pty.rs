//! A program on a pseudo-terminal.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::process::Stdio;

use libc::c_int;
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::process::{Child, Command};

/// The agent's end of a terminal. Dropping it hangs up: the shell gets
/// `SIGHUP`, and whatever still uses the terminal gets errors.
pub struct Pty {
    master: AsyncFd<File>,
    /// The program's end, held until [`Pty::program_ended`]. util-linux's
    /// `login` lets go of the terminal and opens it again; if nobody had it open in between,
    /// reading here would give `EIO`, just as at the real end.
    slave: Option<OwnedFd>,
}

/// Run `program` as the leader of a new session on a new terminal. Its
/// environment is only `TERM`, all its signals are at their defaults, and it
/// has no open file but the terminal. Dropping the [`Child`] kills it.
pub fn spawn(program: &Path, args: &[String], cols: u16, rows: u16) -> io::Result<(Pty, Child)> {
    let (master, slave) = open(cols, rows)?;
    let mut command = Command::new(program);
    command
        .args(args)
        .env_clear()
        .env("TERM", "xterm-256color")
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave.try_clone()?))
        .kill_on_drop(true);
    // SAFETY: `prepare` makes only async-signal-safe calls.
    unsafe { command.pre_exec(prepare) };
    // First what can fail, so that no program is left without its terminal.
    let pty = Pty {
        // SAFETY: a `File` keeps its descriptor, open, until it is dropped.
        master: unsafe { AsyncFd::register(File::from(master)) }?,
        slave: Some(slave),
    };
    Ok((pty, command.spawn()?))
}

/// Both ends of a new terminal, closed on exec; the first doesn't block.
fn open(cols: u16, rows: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: the pointers are valid or null, and on success both are new
    // descriptors that nothing else owns.
    let (master, slave) = unsafe {
        check(libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            &size(cols, rows),
        ))?;
        (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
    };
    for end in [&master, &slave] {
        // SAFETY: a plain call on an open descriptor.
        check(unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) })?;
    }
    // SAFETY: as above.
    unsafe {
        let flags = check(libc::fcntl(master.as_raw_fd(), libc::F_GETFL))?;
        let flags = flags | libc::O_NONBLOCK;
        check(libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags))?;
    }
    Ok((master, slave))
}

/// In the child, between fork and exec: another thread may have held any lock
/// at the fork, so no allocation and nothing but async-signal-safe calls.
fn prepare() -> io::Result<()> {
    // SAFETY: async-signal-safe calls with valid arguments.
    unsafe {
        // Ignored signals and the mask outlive an exec. `SIGPIPE` is ignored by
        // both Rust and systemd. Fails for the signals that can't be changed.
        for signal in 1..=64 {
            libc::signal(signal, libc::SIG_DFL);
        }
        let mut none = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        check(libc::sigprocmask(
            libc::SIG_SETMASK,
            &none,
            std::ptr::null_mut(),
        ))?;
        // The terminal is stdin by now. Only a session leader can take it.
        check(libc::setsid())?;
        check(libc::ioctl(0, libc::TIOCSCTTY, 0))?;
        // Everything the agent opens is closed on exec already, but nothing may
        // slip through to a shell. Marked, not closed: the standard library
        // reports a failed exec through one of them. Needs Linux 5.11.
        let all = libc::c_uint::MAX;
        let mark = libc::CLOSE_RANGE_CLOEXEC;
        if libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, all, mark) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn check(result: c_int) -> io::Result<c_int> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(result)
}

fn size(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl Pty {
    /// Wait for output; 0 is the end. Loses nothing when dropped.
    pub async fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        self.master
            .async_io(Interest::READABLE, |master| read(master, buf))
            .await
    }

    /// Output that is there now; 0 if there is none.
    pub fn read_now(&self, buf: &mut [u8]) -> io::Result<usize> {
        match read(self.master.get_ref(), buf) {
            Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(0),
            read => read,
        }
    }

    /// Write the first part of `bytes`, once there is room. Writes nothing when
    /// dropped before it is done.
    pub async fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        self.master
            .async_io(Interest::WRITABLE, |mut master| master.write(bytes))
            .await
    }

    /// Change the size; the program in the foreground gets `SIGWINCH`.
    pub fn resize(&self, cols: u16, rows: u16) -> io::Result<()> {
        let master = self.master.as_raw_fd();
        // SAFETY: the descriptor is open and the pointer valid.
        check(unsafe { libc::ioctl(master, libc::TIOCSWINSZ, &size(cols, rows)) })?;
        Ok(())
    }

    /// The program is gone: once nothing else has the terminal open, it is at its end.
    pub fn program_ended(&mut self) {
        self.slave = None;
    }

    /// The leader of the session on the terminal, if there is one. Under
    /// util-linux's `login` that is the shell, not the program that was started.
    pub fn leader(&self) -> Option<Process> {
        // SAFETY: plain calls; a pidfd is a new descriptor that nothing else owns.
        unsafe {
            let pid = check(libc::tcgetsid(self.master.as_raw_fd())).ok()?;
            let fd = libc::syscall(libc::SYS_pidfd_open, pid, 0) as c_int;
            check(fd).ok().map(|fd| Process(OwnedFd::from_raw_fd(fd)))
        }
    }
}

/// Read once; `EIO` means that nobody has the other end open any more.
fn read(mut master: &File, buf: &mut [u8]) -> io::Result<usize> {
    match master.read(buf) {
        Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(0),
        read => read,
    }
}

/// A process that isn't our child. Never a later one with the same pid.
pub struct Process(OwnedFd);

impl Process {
    /// Kill it, if it is still there.
    pub fn kill(&self) {
        let (fd, no_info) = (self.0.as_raw_fd(), std::ptr::null::<libc::siginfo_t>());
        // SAFETY: the descriptor is open, and the info may be null.
        unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd, libc::SIGKILL, no_info, 0) };
    }
}
