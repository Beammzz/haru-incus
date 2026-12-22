//! The host shell: a login shell on this host itself, relayed to a stream.
//! What is typed and shown is never logged, nor put in an error.

use std::io;
use std::path::PathBuf;
use std::time::Duration;

use protocol::STREAM_CHUNK;
use serde::Deserialize;
use serde_json::Value;
use tokio::process::Child;
use tokio::time::Instant;

use crate::incus::{err, parse};
use crate::pty::{self, Pty};
use crate::streams::{Input, InputRx, StreamEnd, StreamIo};

/// After the hangup the program must end within this, or it is killed.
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
    let (mut pty, mut child) = match pty::spawn(&shell.program, &shell.args, args.cols, args.rows) {
        Ok(spawned) => spawned,
        Err(e) => {
            let program = shell.program.display();
            return err("shell_failed", format!("cannot start {program}: {e}")).into();
        }
    };
    let id = io.output.id();
    let since = Instant::now();
    tracing::info!("host shell {id} opened for {}", shell.user);

    let ended = tokio::select! {
        biased;
        // Wherever the relay is: a stuck write never sees the input end.
        () = io.output.closed() => Ended::Closed,
        ended = relay(&mut pty, &mut child, &mut io) => ended,
    };
    let leader = pty.leader();
    drop(pty);
    let after = since.elapsed().as_secs();
    tracing::info!("host shell {id} closed after {after} s");

    // Returns at once if it has ended before.
    if tokio::time::timeout(HANGUP_LIMIT, child.wait())
        .await
        .is_err()
    {
        let limit = HANGUP_LIMIT.as_secs();
        tracing::warn!("host shell {id} still runs {limit} s after the hangup: killing it");
        // util-linux's `login` waits for the shell, so that is what ignores the hangup.
        if let Some(leader) = leader {
            leader.kill();
        }
        if let Err(e) = child.kill().await {
            tracing::error!("host shell {id}: {e}");
        }
    }
    match ended {
        Ended::Exited | Ended::Closed => StreamEnd::default(),
        Ended::Failed(e) => err("shell_failed", format!("the terminal failed: {e}")).into(),
    }
}

enum Ended {
    /// The program is gone, and all its output sent.
    Exited,
    /// The hub closed the stream, or the link is lost.
    Closed,
    Failed(io::Error),
}

async fn relay(pty: &mut Pty, child: &mut Child, io: &mut StreamIo) -> Ended {
    if io.output.opened().await.is_err() {
        return Ended::Closed;
    }
    let (output, input) = (&io.output, &mut io.input);
    let mut buf = vec![0; STREAM_CHUNK];
    let to_hub = async {
        loop {
            let read = tokio::select! {
                biased;
                // First: something in the background may print for ever. If the
                // wait fails, there is nothing to wait for either.
                _ = child.wait() => return Ended::Exited,
                read = pty.read(&mut buf) => read,
            };
            match read {
                // Not expected while `pty` holds the other end too.
                Ok(0) => {
                    let _ = child.wait().await;
                    return Ended::Exited;
                }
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
