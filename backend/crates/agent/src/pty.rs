//! A program on a pseudo-terminal.

use std::fs::File;
use std::io::{self, ErrorKind, PipeWriter, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::Path;
use std::process::Stdio;

use libc::{c_int, pid_t};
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
    // First what can fail, so that no program is left without its terminal.
    let pty = Pty {
        // SAFETY: a `File` keeps its descriptor, open, until it is dropped.
        master: unsafe { AsyncFd::register(File::from(master)) }?,
        slave: Some(slave),
    };
    Ok((pty, start(command, Command::spawn)?))
}

/// Start `command` with `spawn`. If that fails with the program running, since
/// tokio couldn't watch it, kill and reap it.
fn start(
    mut command: Command,
    spawn: impl FnOnce(&mut Command) -> io::Result<Child>,
) -> io::Result<Child> {
    // tokio drops such a child without telling its pid, so it tells us itself.
    let (mut pid, tell_pid) = io::pipe()?;
    // SAFETY: `prepare` makes only async-signal-safe calls.
    unsafe { command.pre_exec(move || prepare(&tell_pid)) };
    spawn(&mut command).map_err(|e| {
        // With it goes our writing end: if the child never got to write, the
        // read is at its end.
        drop(command);
        let mut bytes = [0; size_of::<pid_t>()];
        if pid.read_exact(&mut bytes).is_ok() {
            kill_and_reap(pid_t::from_ne_bytes(bytes));
        }
        match e.raw_os_error() {
            Some(libc::ENOSYS) => io::Error::new(
                ErrorKind::Unsupported,
                "it needs Linux 5.11 or newer (close_range)",
            ),
            _ => e,
        }
    })
}

/// Kill and reap our child `pid`, unless it is reaped already.
fn kill_and_reap(pid: pid_t) {
    // SAFETY: plain calls. While nobody has waited for our child the pid stays
    // its own, and the first call finds out: after a failed exec the standard
    // library has reaped it, and this says that there is no such child.
    unsafe {
        if libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG) != 0 {
            return;
        }
        libc::kill(pid, libc::SIGKILL);
    }
    tokio::task::spawn_blocking(move || {
        // SAFETY: as above.
        while unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) } < 0
            && io::Error::last_os_error().kind() == ErrorKind::Interrupted
        {}
    });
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
fn prepare(tell_pid: &PipeWriter) -> io::Result<()> {
    // SAFETY: async-signal-safe calls with valid arguments.
    unsafe {
        let pid = libc::getpid();
        let len = size_of::<pid_t>();
        if libc::write(tell_pid.as_raw_fd(), (&raw const pid).cast(), len) < 0 {
            return Err(io::Error::last_os_error());
        }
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
        // reports a failed exec through one of them. Before Linux 5.11 it fails
        // with either error; only the number gets to the parent.
        let all = libc::c_uint::MAX;
        let mark = libc::CLOSE_RANGE_CLOEXEC;
        if libc::syscall(libc::SYS_close_range, 3 as libc::c_uint, all, mark) < 0 {
            let e = io::Error::last_os_error();
            return Err(match e.raw_os_error() {
                Some(libc::EINVAL) => io::Error::from_raw_os_error(libc::ENOSYS),
                _ => e,
            });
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

    /// The session on the terminal, if there is one, by the pid of its leader.
    pub fn session(&self) -> Option<pid_t> {
        // SAFETY: a plain call on an open descriptor.
        check(unsafe { libc::tcgetsid(self.master.as_raw_fd()) }).ok()
    }
}

/// Read once; `EIO` means that nobody has the other end open any more.
fn read(mut master: &File, buf: &mut [u8]) -> io::Result<usize> {
    match master.read(buf) {
        Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(0),
        read => read,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_program_that_tokio_cannot_watch_is_reaped() {
        let (_master, slave) = open(80, 24).unwrap();
        let mut command = Command::new("sleep");
        command.arg("100").stdin(slave);
        let mut pid = 0;
        let result = start(command, |command| {
            // As tokio does: the child is dropped, and only the error is left.
            pid = command.as_std_mut().spawn()?.id();
            Err(io::Error::from_raw_os_error(libc::ENOSPC))
        });
        assert_eq!(result.unwrap_err().raw_os_error(), Some(libc::ENOSPC));
        assert_ne!(pid, 0);
        for tries in 0.. {
            if !Path::new(&format!("/proc/{pid}")).exists() {
                break;
            }
            assert!(tries < 500, "still there");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn an_old_kernel_is_named() {
        let old = |_: &mut Command| Err(io::Error::from_raw_os_error(libc::ENOSYS));
        let error = start(Command::new("true"), old).unwrap_err();
        assert!(error.to_string().contains("Linux 5.11"), "{error}");
    }
}
