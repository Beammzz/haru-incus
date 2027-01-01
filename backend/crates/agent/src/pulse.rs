//! Signs of life of the link to the hub, for the two that would otherwise never
//! know that this agent is no good: systemd's watchdog, and the updater that
//! has just switched the host to a new system.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use protocol::systemd;
use tokio::time::Instant;

/// The link's loop waits for nothing longer than some time limits and a pause
/// of 30 s. When it shows nothing for this long, it hangs.
pub const STALL_LIMIT: Duration = Duration::from_secs(5 * 60);
/// The link file is written at most this often.
const TOUCH_EVERY: Duration = Duration::from_secs(10);

pub struct Pulse {
    /// When the link's loop last went on.
    moved: Mutex<Instant>,
    /// When the link file was last written.
    touched: Mutex<Option<Instant>>,
    link_file: Option<PathBuf>,
}

impl Default for Pulse {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Pulse {
    /// `link_file` is written again and again while the hub answers.
    pub fn new(link_file: Option<PathBuf>) -> Self {
        Self {
            moved: Mutex::new(Instant::now()),
            touched: Mutex::new(None),
            link_file,
        }
    }

    /// The link's loop goes on, with or without a hub.
    pub fn moves(&self) {
        *self.moved.lock().unwrap() = Instant::now();
    }

    /// The hub has sent something.
    pub fn heard(&self) {
        self.moves();
        let Some(file) = &self.link_file else { return };
        let mut touched = self.touched.lock().unwrap();
        if touched.is_some_and(|at| at.elapsed() < TOUCH_EVERY) {
            return;
        }
        *touched = Some(Instant::now());
        // In `/run`, so in memory.
        if let Err(e) = std::fs::write(file, "") {
            tracing::warn!("writing {}: {e}", file.display());
        }
    }

    fn stalls(&self) -> bool {
        self.moved.lock().unwrap().elapsed() > STALL_LIMIT
    }

    /// Keep systemd's watchdog quiet for as long as the link's loop goes on.
    pub async fn watch(&self) {
        let Some(period) = systemd::watchdog_period() else {
            return;
        };
        loop {
            if self.stalls() {
                tracing::error!("the link to the hub hangs; systemd will restart the agent");
            } else if let Err(e) = systemd::pet() {
                tracing::warn!("telling systemd's watchdog: {e}");
            }
            tokio::time::sleep(period).await;
        }
    }
}

/// The link file of the agent in the system at `system`, as its unit says.
/// `None`: no agent, or one from before there was such a file.
pub fn link_file_of(system: &Path) -> Option<PathBuf> {
    const FLAG: &str = "--link-file=";
    let unit = system.join("etc/systemd/system/incus-ui-agent.service");
    let unit = std::fs::read_to_string(unit).ok()?;
    let value = &unit[unit.find(FLAG)? + FLAG.len()..];
    let end = value.find(|c: char| c == '"' || c.is_whitespace());
    let path = PathBuf::from(&value[..end.unwrap_or(value.len())]);
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_loop_that_stands_still_stalls() {
        let pulse = Pulse::default();
        tokio::time::advance(STALL_LIMIT).await;
        assert!(!pulse.stalls());
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(pulse.stalls());
        pulse.heard();
        assert!(!pulse.stalls());
    }

    #[tokio::test(start_paused = true)]
    async fn the_link_file_comes_back_while_the_hub_answers() {
        let file = std::env::temp_dir().join(format!("haru-pulse-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let pulse = Pulse::new(Some(file.clone()));
        pulse.moves();
        assert!(!file.exists());
        pulse.heard();
        std::fs::remove_file(&file).unwrap();
        pulse.heard();
        assert!(!file.exists());
        tokio::time::advance(TOUCH_EVERY).await;
        pulse.heard();
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn the_unit_says_where_the_link_file_is() {
        let system = std::env::temp_dir().join(format!("haru-unit-{}", std::process::id()));
        let units = system.join("etc/systemd/system");
        std::fs::create_dir_all(&units).unwrap();
        assert_eq!(link_file_of(&system), None);
        for (exec, file) in [
            (
                r#""/a" "run" "--link-file=/run/x.linked" "--b""#,
                Some("/run/x.linked"),
            ),
            ("/a run --link-file=/run/x", Some("/run/x")),
            (r#""/a" "run" "--link-file=x""#, None),
            (r#""/a" "run""#, None),
        ] {
            let unit = format!("[Service]\nExecStart={exec}\nUser=root\n");
            std::fs::write(units.join("incus-ui-agent.service"), unit).unwrap();
            assert_eq!(link_file_of(&system), file.map(PathBuf::from), "{exec}");
        }
        std::fs::remove_dir_all(&system).unwrap();
    }
}
