//! Read the systemd journal of `incus-ui.service` or `incus-ui-agent.service`.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use protocol::RpcError;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::process::Command;

pub const DEFAULT_LINES: u32 = 200;
pub const MAX_LINES: u32 = 1000;
pub const MAX_BYTES: usize = 256 * 1024;
pub const TIMEOUT: Duration = Duration::from_secs(10);

const MAX_ERR_STDERR: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Hub,
    Agent,
}

impl Unit {
    /// The fixed systemd unit name; never taken from outside input.
    pub const fn service(self) -> &'static str {
        match self {
            Self::Hub => "incus-ui.service",
            Self::Agent => "incus-ui-agent.service",
        }
    }
}

fn default_lines() -> u32 {
    DEFAULT_LINES
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LogsArgs {
    unit: Unit,
    #[serde(default = "default_lines")]
    lines: u32,
}

/// Handle `host.logs {unit: "hub"|"agent", lines?: u32}`.
pub async fn handle(journalctl: &Path, is_hub_host: bool, args: Value) -> Result<Value, RpcError> {
    let args: LogsArgs = serde_json::from_value(args).map_err(|_| RpcError {
        code: "bad_args".into(),
        message: format!("expected {{\"unit\": \"hub\"|\"agent\", \"lines\": 1..={MAX_LINES}}}"),
    })?;
    if !(1..=MAX_LINES).contains(&args.lines) {
        return Err(RpcError {
            code: "bad_args".into(),
            message: format!("lines must be between 1 and {MAX_LINES}"),
        });
    }
    if args.unit == Unit::Hub && !is_hub_host {
        return Err(RpcError {
            code: "no_such_unit".into(),
            message: "this host does not run the hub".into(),
        });
    }
    read(journalctl, args.unit, args.lines).await
}

/// Run `journalctl -u <unit> -n <lines> -o short-iso --no-pager` with a 10 s
/// timeout and `kill_on_drop`, keeping the newest `<= 256 KiB` at a line
/// boundary.
pub async fn read(journalctl: &Path, unit: Unit, lines: u32) -> Result<Value, RpcError> {
    if !(1..=MAX_LINES).contains(&lines) {
        return Err(RpcError {
            code: "bad_args".into(),
            message: format!("lines must be between 1 and {MAX_LINES}"),
        });
    }
    let lines_arg = lines.to_string();
    let child = Command::new(journalctl)
        .args([
            "-u",
            unit.service(),
            "-n",
            &lines_arg,
            "-o",
            "short-iso",
            "--no-pager",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| RpcError {
            code: "logs_failed".into(),
            message: format!("starting {}: {e}", journalctl.display()),
        })?;

    let output = match tokio::time::timeout(TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => {
            return Err(RpcError {
                code: "logs_failed".into(),
                message: format!("waiting for journalctl: {e}"),
            });
        }
        Err(_) => {
            return Err(RpcError {
                code: "logs_failed".into(),
                message: format!("journalctl timed out after {} s", TIMEOUT.as_secs()),
            });
        }
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.trim();
        let detail = if detail.len() > MAX_ERR_STDERR {
            let mut end = MAX_ERR_STDERR;
            while !detail.is_char_boundary(end) {
                end -= 1;
            }
            &detail[..end]
        } else {
            detail
        };
        let message = if detail.is_empty() {
            format!("journalctl exited with {}", output.status)
        } else {
            format!("journalctl exited with {}: {detail}", output.status)
        };
        return Err(RpcError {
            code: "logs_failed".into(),
            message,
        });
    }

    let full = String::from_utf8_lossy(&output.stdout);
    let (text, truncated) = tail_lines(&full, MAX_BYTES);
    Ok(json!({
        "text": text,
        "truncated": truncated,
    }))
}

/// Keep the newest `<= max` bytes of `text`, advancing to the next line
/// boundary when cutting in the middle of a line.
fn tail_lines(text: &str, max: usize) -> (&str, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    if start > 0
        && text.as_bytes()[start - 1] != b'\n'
        && let Some(rel) = text[start..].find('\n')
    {
        let after = start + rel + 1;
        if after < text.len() {
            start = after;
        }
    }
    (&text[start..], true)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::json;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let dir = std::env::temp_dir().join(format!(
                "incus-ui-agent-journal-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_script(dir: &TempDir, name: &str, body: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn runs_only_the_two_units() {
        let dir = TempDir::new();
        let ran = dir.path().join("ran");
        let args_file = dir.path().join("args");
        let fake = write_script(
            &dir,
            "journalctl",
            &format!(
                "touch '{}'\nprintf '%s\\n' \"$@\" > '{}'\necho '2026-12-24T00:00:00+0000 host unit: ok'",
                ran.display(),
                args_file.display()
            ),
        );

        let err = handle(&fake, true, json!({"unit": "sshd", "lines": 200}))
            .await
            .unwrap_err();
        assert_eq!(err.code, "bad_args");
        assert!(!ran.exists(), "journalctl must not run for an unknown unit");

        let res = handle(&fake, true, json!({"unit": "hub", "lines": 200}))
            .await
            .unwrap();
        assert_eq!(res["truncated"], false);
        let recorded: Vec<String> = fs::read_to_string(&args_file)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            recorded,
            vec![
                "-u",
                "incus-ui.service",
                "-n",
                "200",
                "-o",
                "short-iso",
                "--no-pager",
            ]
        );

        let res = handle(&fake, false, json!({"unit": "agent", "lines": 200}))
            .await
            .unwrap();
        assert_eq!(res["truncated"], false);
        let recorded: Vec<String> = fs::read_to_string(&args_file)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            recorded,
            vec![
                "-u",
                "incus-ui-agent.service",
                "-n",
                "200",
                "-o",
                "short-iso",
                "--no-pager",
            ]
        );
    }

    #[tokio::test]
    async fn keeps_the_newest_256_kib() {
        let dir = TempDir::new();
        // Emit 4000 lines of ~100 bytes each (~400 KiB > 256 KiB).
        let fake = write_script(
            &dir,
            "journalctl",
            r#"i=1
while [ "$i" -le 4000 ]; do
  printf 'line-%04d xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n' "$i"
  i=$((i + 1))
done"#,
        );

        let res = read(&fake, Unit::Agent, 1000).await.unwrap();
        assert_eq!(res["truncated"], true);
        let text = res["text"].as_str().unwrap();
        assert!(
            text.len() <= MAX_BYTES,
            "len {} > {}",
            text.len(),
            MAX_BYTES
        );
        assert!(text.len() > MAX_BYTES - 256, "cut too much: {}", text.len());
        assert!(
            text.starts_with("line-"),
            "must cut at a line boundary, started with: {:?}",
            &text[..text.len().min(32)]
        );
        assert!(
            text.ends_with("line-4000 xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n"),
            "must keep the newest line"
        );
    }

    #[tokio::test]
    async fn a_hub_log_only_on_the_hubs_host() {
        let dir = TempDir::new();
        let ran = dir.path().join("ran");
        let fake = write_script(&dir, "journalctl", &format!("touch '{}'", ran.display()));

        let err = handle(&fake, false, json!({"unit": "hub", "lines": 200}))
            .await
            .unwrap_err();
        assert_eq!(err.code, "no_such_unit");
        assert!(!ran.exists(), "journalctl must not run when not hub host");
    }
}
