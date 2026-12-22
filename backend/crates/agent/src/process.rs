//! Processes that aren't the agent's children: found in `/proc`, then held by
//! a pidfd, so that a signal never reaches a later one with the same pid.

use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

use libc::{c_int, pid_t};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// Processes by pid, with `None` for one that has ended by now.
pub type Found = Vec<(pid_t, io::Result<Option<Process>>)>;

/// The children of `parent` that are in `session`.
pub fn children(session: pid_t, parent: pid_t) -> io::Result<Found> {
    find(|p| p.session == session && p.parent == parent)
}

/// The shell that `login` started in `session` at `since` (see [`now`]) or
/// later, even if `login` has died since.
pub fn born_since(session: pid_t, login: pid_t, since: u64) -> io::Result<Found> {
    find(|p| newborn(p, session, login, since))
}

fn newborn(p: &Stat, session: pid_t, login: pid_t, since: u64) -> bool {
    // Orphans go to the nearest subreaper above them, else to pid 1. Above
    // `login` are only the agent, which isn't one, and systemd, pid 1 itself.
    // An agent started by hand in a user's session has `systemd --user` there:
    // then the orphan isn't found, so the worst is that it isn't killed.
    let by_login = p.parent == login || p.parent == 1;
    p.session == session && p.pid != login && by_login && p.start >= since
}

/// The time as `/proc` has it for the start of a process: clock ticks since boot.
pub fn now() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the pointer is valid. Neither call can fail with these arguments.
    let per_second = unsafe {
        libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time);
        libc::sysconf(libc::_SC_CLK_TCK) as u64
    };
    time.tv_sec as u64 * per_second + time.tv_nsec as u64 * per_second / 1_000_000_000
}

fn find(wanted: impl Fn(&Stat) -> bool) -> io::Result<Found> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let name = entry?.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse().ok()) else {
            continue;
        };
        if let Some(stat) = Stat::read(pid)?.filter(&wanted) {
            found.push((pid, Process::open(&stat)));
        }
    }
    Ok(found)
}

#[derive(Debug, PartialEq, Eq)]
struct Stat {
    pid: pid_t,
    parent: pid_t,
    session: pid_t,
    /// In clock ticks since boot.
    start: u64,
}

impl Stat {
    /// `None` if there is no such process.
    fn read(pid: pid_t) -> io::Result<Option<Stat>> {
        // Bytes: the name in it can be anything.
        match fs::read(format!("/proc/{pid}/stat")) {
            Ok(text) => Stat::parse(pid, &text)
                .map(Some)
                .ok_or_else(|| io::Error::other("unreadable /proc/<pid>/stat")),
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn parse(pid: pid_t, text: &[u8]) -> Option<Stat> {
        // The name may hold spaces and brackets, what follows it doesn't.
        let name_end = text.iter().rposition(|&b| b == b')')?;
        let rest = str::from_utf8(&text[name_end + 1..]).ok()?;
        let fields: Vec<&str> = rest.split_whitespace().collect();
        Some(Stat {
            pid,
            parent: fields.get(1)?.parse().ok()?,
            session: fields.get(3)?.parse().ok()?,
            start: fields.get(19)?.parse().ok()?,
        })
    }
}

/// A running process, or one that has ended since.
pub struct Process(AsyncFd<OwnedFd>);

impl Process {
    /// `None` if it has ended.
    fn open(stat: &Stat) -> io::Result<Option<Process>> {
        // SAFETY: a plain call; on success the descriptor is new and only ours.
        let fd = unsafe {
            let fd = libc::syscall(libc::SYS_pidfd_open, stat.pid, 0) as c_int;
            if fd < 0 {
                let e = io::Error::last_os_error();
                return match e.raw_os_error() {
                    Some(libc::ESRCH) => Ok(None),
                    _ => Err(e),
                };
            }
            OwnedFd::from_raw_fd(fd)
        };
        // The pid may have gone to another process in between. If not, the one
        // that was found is still there, so the descriptor is its.
        match Stat::read(stat.pid)? {
            Some(again) if again.start == stat.start && again.session == stat.session => {}
            _ => return Ok(None),
        }
        // SAFETY: an `OwnedFd` keeps its descriptor, open, until it is dropped.
        let fd = unsafe { AsyncFd::register_with_interest(fd, Interest::READABLE) }?;
        Ok(Some(Process(fd)))
    }

    /// Wait for its end.
    pub async fn ended(&self) -> io::Result<()> {
        self.0.readable().await?.retain_ready();
        Ok(())
    }

    pub fn has_ended(&self) -> bool {
        let mut poll = libc::pollfd {
            fd: self.0.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the pointer is valid, and it doesn't wait.
        unsafe { libc::poll(&mut poll, 1, 0) == 1 }
    }

    pub fn kill(&self) -> io::Result<()> {
        let (fd, no_info) = (self.0.as_raw_fd(), std::ptr::null::<libc::siginfo_t>());
        // SAFETY: the descriptor is open, and the info may be null.
        let result =
            unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd, libc::SIGKILL, no_info, 0) };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_can_not_fake_the_other_fields() {
        let mut text = b"42 (a) S 1 1 1 ) \xff(b) S 7 8 9 34816 8 4194304 ".to_vec();
        text.extend(b"0 0 0 0 0 0 0 0 20 0 1 0 12345 99 1\n");
        let stat = Stat {
            pid: 42,
            parent: 7,
            session: 9,
            start: 12345,
        };
        assert_eq!(Stat::parse(42, &text), Some(stat));
        assert_eq!(Stat::parse(42, b"42 (sh) S 1"), None);
        assert_eq!(Stat::parse(42, b""), None);
    }

    #[test]
    fn only_a_shell_is_newborn() {
        let shell = |parent, session, start| Stat {
            pid: 50,
            parent,
            session,
            start,
        };
        assert!(newborn(&shell(40, 40, 7), 40, 40, 7));
        assert!(newborn(&shell(1, 40, 8), 40, 40, 7), "`login` is dead");
        assert!(!newborn(&shell(45, 40, 8), 40, 40, 7), "a job's");
        assert!(!newborn(&shell(1, 40, 6), 40, 40, 7), "an old job");
        assert!(!newborn(&shell(1, 41, 8), 40, 40, 7), "another session");
        let login = Stat {
            pid: 40,
            ..shell(1, 40, 8)
        };
        assert!(!newborn(&login, 40, 40, 7), "`login` itself");
    }

    #[tokio::test]
    async fn another_process_with_the_pid_is_not_taken() {
        let me = std::process::id() as pid_t;
        let mut stat = Stat::read(me).unwrap().unwrap();
        assert!(stat.start <= now());
        assert!(Process::open(&stat).unwrap().is_some());
        stat.start -= 1;
        assert!(Process::open(&stat).unwrap().is_none());
    }
}
