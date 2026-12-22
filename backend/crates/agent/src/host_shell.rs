//! The host shell: a login shell on this host itself, relayed to a stream.
//! What is typed and shown is never logged, nor put in an error.

use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::Duration;

use libc::pid_t;
use protocol::STREAM_CHUNK;
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Child;
use tokio::time::Instant;

use crate::incus::{err, parse};
use crate::process::{self, Found, Process};
use crate::pty::{self, Pty};
use crate::streams::{Input, InputRx, StreamEnd, StreamIo};

/// After the hangup the program and its shell must end within this, or they are killed.
pub const HANGUP_LIMIT: Duration = Duration::from_secs(10);

/// More than a terminal can hold (the kernel's limits are 8 KiB and 4 KiB).
const LEFT_IN_PTY: usize = 64 << 10;

/// The program that host shells run.
pub struct HostShell {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// Whose shell it is, for the log.
    pub user: String,
}

impl HostShell {
    /// `<program> -f <user>`: `login` for `user`, without asking for a password.
    /// It makes a session of its own, so what is left running there (`tmux`)
    /// outlives the agent. It always exits 0.
    pub fn login(program: PathBuf, user: &str) -> anyhow::Result<HostShell> {
        // Anything else could be read as an option.
        let mut chars = user.bytes();
        let valid = chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == b'_')
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-".contains(&c));
        anyhow::ensure!(
            valid,
            "bad shell user {user:?}: it must match [a-z_][a-z0-9_-]*"
        );
        Ok(HostShell {
            program,
            args: vec!["-f".to_owned(), user.to_owned()],
            user: user.to_owned(),
        })
    }
}

#[derive(Deserialize)]
struct Args {
    cols: u16,
    rows: u16,
}

/// Stream kind `host.shell {cols, rows}`.
pub async fn host_shell(shell: &HostShell, args: Value, mut io: StreamIo) -> StreamEnd {
    let args: Args = match parse(args) {
        Ok(args) => args,
        Err(e) => return e.into(),
    };
    let (mut pty, mut login) = match pty::spawn(&shell.program, &shell.args, args.cols, args.rows) {
        Ok((pty, child)) => (pty, Login(Some(child))),
        Err(e) => {
            let program = shell.program.display();
            return err("shell_failed", format!("cannot start {program}: {e}")).into();
        }
    };
    let log = Logged::opened(io.output.id(), &shell.user);

    let ended = tokio::select! {
        biased;
        // Wherever the relay is: a stuck write never sees the input end.
        () = io.output.closed() => Ended::Closed,
        ended = relay(&mut pty, &mut login, &mut io) => ended,
    };
    match ended {
        Ended::Exited => StreamEnd::default(),
        Ended::Closed => {
            hang_up(pty, login, log).await;
            StreamEnd::default()
        }
        Ended::Failed(e) => {
            hang_up(pty, login, log).await;
            err("shell_failed", format!("lost the shell: {e}")).into()
        }
    }
}

/// The log lines of a host shell: the second one comes however it ends.
struct Logged {
    id: u32,
    since: Instant,
}

impl Logged {
    fn opened(id: u32, user: &str) -> Logged {
        tracing::info!("host shell {id} opened for {user}");
        Logged {
            id,
            since: Instant::now(),
        }
    }
}

impl Drop for Logged {
    fn drop(&mut self) {
        let after = self.since.elapsed().as_secs();
        tracing::info!("host shell {} closed after {after} s", self.id);
    }
}

/// The program. Dropping it kills it, and tokio reaps it, unless somebody else
/// has reaped it: then its pid may be another process by now.
struct Login(Option<Child>);

impl Login {
    /// Its pid, until it is reaped.
    fn id(&self) -> Option<pid_t> {
        Some(self.0.as_ref()?.id()? as pid_t)
    }

    async fn wait(&mut self) -> io::Result<ExitStatus> {
        let gone = || io::Error::from_raw_os_error(libc::ECHILD);
        let exit = self.0.as_mut().ok_or_else(gone)?.wait().await;
        if exit
            .as_ref()
            .is_err_and(|e| e.raw_os_error() == gone().raw_os_error())
        {
            // A drop would send a signal to the bare pid. This leaks a pidfd.
            std::mem::forget(self.0.take());
        }
        exit
    }

    /// `None` if it is reaped already.
    fn kill(&mut self) -> Option<(pid_t, io::Result<()>)> {
        Some((self.id()?, self.0.as_mut()?.start_kill()))
    }
}

/// Close the terminal, and see that `login` and its shell end. What the shell
/// started is left alone: a `nohup` job or a `tmux` server is meant to stay.
///
/// util-linux's `login` waits for the shell. shadow's leads the session, so it
/// dies of the hangup at once, and the shell may outlive it.
async fn hang_up(pty: Pty, mut login: Login, log: Logged) {
    let id = log.id;
    let ids = pty.session().zip(login.id());
    let since = process::now();
    let mut shells = Vec::new();
    let mut none_yet = false;
    if let Some((session, login)) = ids {
        let found = search(move || process::children(session, login)).await;
        none_yet = found.as_ref().is_ok_and(Vec::is_empty);
        shells = watched(id, found);
    }
    // The kernel has sent the signals when this returns.
    drop(pty);
    drop(log);
    if let (true, Some((session, login))) = (none_yet, ids) {
        // `login` may have started the shell since the search. Only what is that
        // new counts: if the shell has just ended, others are what it left.
        let found = search(move || process::born_since(session, login, since)).await;
        shells = watched(id, found);
    }

    let limit = Instant::now() + HANGUP_LIMIT;
    let (exit, _) = tokio::join!(
        tokio::time::timeout_at(limit, login.wait()),
        tokio::time::timeout_at(limit, async {
            for (_, shell) in &shells {
                // If this fails, `has_ended` still knows.
                let _ = shell.ended().await;
            }
        })
    );
    for (pid, shell) in shells {
        if !shell.has_ended() {
            log_kill(id, pid, shell.kill());
        }
    }
    match exit {
        Ok(Ok(_)) => return,
        Ok(Err(e)) => tracing::error!("host shell {id}: waiting for `login`: {e}"),
        Err(_) => {}
    }
    let Some((pid, killed)) = login.kill() else {
        return;
    };
    log_kill(id, pid, killed);
    if let Err(e) = login.wait().await {
        tracing::error!("host shell {id}: waiting for `login`: {e}");
    }
}

/// `/proc` may be long.
async fn search(find: impl FnOnce() -> io::Result<Found> + Send + 'static) -> io::Result<Found> {
    tokio::task::spawn_blocking(find)
        .await
        .unwrap_or_else(|e| Err(io::Error::other(e)))
}

/// The processes that can be watched, and killed.
fn watched(id: u32, found: io::Result<Found>) -> Vec<(pid_t, Process)> {
    let failed = |e: io::Error| {
        tracing::error!("host shell {id}: cannot tell whether its shell ends, look for it: {e}");
    };
    let found = found.unwrap_or_else(|e| {
        failed(e);
        Vec::new()
    });
    found
        .into_iter()
        .filter_map(|(pid, process)| match process {
            Ok(process) => process.map(|process| (pid, process)),
            Err(e) => {
                failed(e);
                None
            }
        })
        .collect()
}

fn log_kill(id: u32, pid: pid_t, killed: io::Result<()>) {
    let limit = HANGUP_LIMIT.as_secs();
    match killed {
        Ok(()) => tracing::warn!(
            "host shell {id}: killed process {pid}, {limit} s after the hangup it ignored"
        ),
        Err(e) => tracing::error!("host shell {id}: process {pid} still runs, can't kill it: {e}"),
    }
}

enum Ended {
    /// The program is gone, and all its output sent.
    Exited,
    /// The hub closed the stream, or the link is lost.
    Closed,
    Failed(io::Error),
}

impl From<io::Result<ExitStatus>> for Ended {
    fn from(exit: io::Result<ExitStatus>) -> Ended {
        match exit {
            Ok(_) => Ended::Exited,
            Err(e) => Ended::Failed(e),
        }
    }
}

async fn relay(pty: &mut Pty, login: &mut Login, io: &mut StreamIo) -> Ended {
    if io.output.opened().await.is_err() {
        return Ended::Closed;
    }
    let (output, input) = (&io.output, &mut io.input);
    let mut buf = vec![0; STREAM_CHUNK];
    let to_hub = async {
        loop {
            let read = tokio::select! {
                biased;
                // First: something in the background may print for ever.
                exit = login.wait() => return exit.into(),
                read = pty.read(&mut buf) => read,
            };
            match read {
                // Not expected while `pty` holds the other end too.
                Ok(0) => return login.wait().await.into(),
                Ok(n) if output.data(&buf[..n]).await.is_err() => return Ended::Closed,
                Ok(_) => {}
                Err(e) => return Ended::Failed(e),
            }
        }
    };
    // Side by side: a shell that doesn't read can still print.
    let ended = tokio::select! {
        ended = to_hub => ended,
        () = to_shell(pty, input) => Ended::Closed,
    };
    if !matches!(ended, Ended::Exited) {
        return ended;
    }

    // What the shell printed last is still in the terminal. Don't wait for its
    // end: a process in the background may keep it open, or go on printing.
    pty.program_ended();
    let mut left = LEFT_IN_PTY;
    while left > 0 {
        match pty.read_now(&mut buf) {
            Ok(0) => break,
            Ok(n) if output.data(&buf[..n]).await.is_err() => return Ended::Closed,
            Ok(n) => left = left.saturating_sub(n),
            Err(e) => return Ended::Failed(e),
        }
    }
    Ended::Exited
}

/// Relay the input until the stream is closed. A write or resize that fails
/// means that the terminal is at its end, which the reading side sees.
async fn to_shell(pty: &Pty, input: &mut InputRx) {
    while let Some(next) = input.recv().await {
        match next {
            Input::Resize { cols, rows } => {
                let _ = pty.resize(cols, rows);
            }
            Input::Data(bytes) => {
                let mut rest = &bytes[..];
                while !rest.is_empty() {
                    // A program that doesn't read can still be resized.
                    tokio::select! {
                        written = pty.write(rest) => match written {
                            Ok(n) => rest = &rest[n..],
                            Err(_) => break,
                        },
                        (cols, rows) = input.resized() => {
                            let _ = pty.resize(cols, rows);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login() -> (Pty, Login) {
        let args = ["-c", "trap '' HUP; while :; do :; done"].map(String::from);
        let (pty, child) = pty::spawn("/bin/sh".as_ref(), &args, 80, 24).unwrap();
        (pty, Login(Some(child)))
    }

    #[tokio::test]
    async fn a_login_that_another_reaped_is_never_signalled() {
        let (_pty, mut login) = login();
        let pid = login.id().unwrap();
        // SAFETY: plain calls, on our own child.
        unsafe {
            libc::kill(pid, libc::SIGKILL);
            assert_eq!(libc::waitpid(pid, std::ptr::null_mut(), 0), pid);
        }
        let e = login.wait().await.unwrap_err();
        assert_eq!(e.raw_os_error(), Some(libc::ECHILD));
        // No `Child` is left whose drop could kill, whatever has the pid now.
        assert!(login.0.is_none());
        assert_eq!(login.id(), None);
        assert!(login.wait().await.is_err());
    }

    #[tokio::test]
    async fn a_dropped_login_is_killed_and_reaped() {
        let (pty, login) = login();
        let proc = format!("/proc/{}", login.id().unwrap());
        drop((login, pty));
        for tries in 0.. {
            if !std::fs::exists(&proc).unwrap() {
                break;
            }
            assert!(tries < 500, "still there");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
