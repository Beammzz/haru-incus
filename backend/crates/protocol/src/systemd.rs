//! The part of systemd's notify protocol that both services need: the
//! watchdog. Without `WatchdogSec` in the unit nothing here does anything.

use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::time::Duration;

/// How often to call [`pet`]: a third of what systemd allows between two.
/// `None`: it doesn't watch this process.
pub fn watchdog_period() -> Option<Duration> {
    let var = |name| std::env::var(name).ok();
    period(
        var("WATCHDOG_USEC").as_deref(),
        var("WATCHDOG_PID").as_deref(),
        std::process::id(),
    )
}

fn period(usec: Option<&str>, pid: Option<&str>, own: u32) -> Option<Duration> {
    if pid.is_some_and(|pid| pid.parse() != Ok(own)) {
        return None;
    }
    let usec: u64 = usec?.parse().ok()?;
    (usec > 0).then(|| Duration::from_micros(usec / 3))
}

/// Tell systemd that this process is well. It kills the service, and starts it
/// again, when it hasn't heard so for `WatchdogSec`.
pub fn pet() -> io::Result<()> {
    match std::env::var("NOTIFY_SOCKET") {
        Ok(path) => send(&path, "WATCHDOG=1"),
        Err(_) => Ok(()),
    }
}

fn send(path: &str, message: &str) -> io::Result<()> {
    let to = match path.strip_prefix('@') {
        Some(name) => SocketAddr::from_abstract_name(name)?,
        None => SocketAddr::from_pathname(path)?,
    };
    let socket = UnixDatagram::unbound()?;
    socket.set_nonblocking(true)?;
    socket.send_to_addr(message.as_bytes(), &to).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_third_of_what_the_unit_allows() {
        let secs = |s| Some(Duration::from_secs(s));
        assert_eq!(period(Some("90000000"), None, 7), secs(30));
        assert_eq!(period(Some("90000000"), Some("7"), 7), secs(30));
        // That of a parent, which its children inherit.
        assert_eq!(period(Some("90000000"), Some("8"), 7), None);
        for off in [None, Some("0"), Some("x")] {
            assert_eq!(period(off, None, 7), None);
        }
    }

    #[test]
    fn both_kinds_of_socket_get_the_message() {
        let name = format!("haru-notify-{}", std::process::id());
        let file = std::env::temp_dir().join(&name);
        let _ = std::fs::remove_file(&file);
        let on_disk = UnixDatagram::bind(&file).unwrap();
        let hidden = SocketAddr::from_abstract_name(&name).unwrap();
        let hidden = UnixDatagram::bind_addr(&hidden).unwrap();
        send(file.to_str().unwrap(), "WATCHDOG=1").unwrap();
        send(&format!("@{name}"), "WATCHDOG=1").unwrap();
        for socket in [on_disk, hidden] {
            let mut got = [0; 32];
            let n = socket.recv(&mut got).unwrap();
            assert_eq!(&got[..n], b"WATCHDOG=1");
        }
        std::fs::remove_file(&file).unwrap();
        assert!(send(file.to_str().unwrap(), "WATCHDOG=1").is_err());
    }
}
