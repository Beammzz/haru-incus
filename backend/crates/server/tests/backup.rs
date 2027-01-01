//! `incus-ui admin backup`, on the files of a real hub.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use server::agents::identity;
use server::{backup, db};

struct Dirs {
    data: PathBuf,
    to: PathBuf,
}

impl Dirs {
    fn new(tag: &str) -> Dirs {
        let root = std::env::temp_dir().join(format!("haru-backup-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let to = root.join("to");
        std::fs::create_dir_all(&to).unwrap();
        Dirs {
            data: root.join("data"),
            to,
        }
    }

    fn listed(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.to).unwrap();
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.to.parent().unwrap());
    }
}

/// 2027-01-15, 08:00 UTC, and `n` days.
fn day(n: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_800_000_000 + n * 86_400)
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn a_hub_starts_from_its_backup() {
    let dirs = Dirs::new("whole");
    let pool = db::open(&dirs.data).await.unwrap();
    let id = identity::load_or_create(&dirs.data, &[]).unwrap();
    // While the hub has it open, and with what is only in the log yet.
    sqlx::query("INSERT INTO hosts (id, name, created_at) VALUES ('h', 'homelab', 1)")
        .execute(&pool)
        .await
        .unwrap();
    let made = backup::create(&dirs.data, &dirs.to, 7, day(0))
        .await
        .unwrap();
    assert_eq!(dirs.listed(), ["incus-ui-20270115T080000Z"]);
    assert_eq!(mode(&made), 0o700);
    for private in ["incus-ui.db", "hub.key"] {
        assert_eq!(mode(&made.join(private)), 0o600, "{private}");
    }

    let restored = db::open(&made).await.unwrap();
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM hosts")
        .fetch_all(&restored)
        .await
        .unwrap();
    assert_eq!(names, ["homelab"]);
    let same = identity::load_or_create(&made, &[]).unwrap();
    assert_eq!(same.fingerprint, id.fingerprint);
}

#[tokio::test]
async fn the_newest_are_kept_and_nothing_else_is_touched() {
    let dirs = Dirs::new("keep");
    db::open(&dirs.data).await.unwrap().close().await;
    identity::load_or_create(&dirs.data, &[]).unwrap();
    for other in [
        "incus-ui-before-the-move",
        ".unfinished-incus-ui-x",
        "photos",
    ] {
        std::fs::create_dir(dirs.to.join(other)).unwrap();
    }
    for n in 0..4 {
        let made = backup::create(&dirs.data, &dirs.to, 2, day(n)).await;
        made.unwrap();
    }
    assert_eq!(
        dirs.listed(),
        [
            "incus-ui-20270117T080000Z",
            "incus-ui-20270118T080000Z",
            "incus-ui-before-the-move",
            "photos",
        ]
    );
    // Neither over another one, nor without any left.
    assert!(
        backup::create(&dirs.data, &dirs.to, 2, day(3))
            .await
            .is_err()
    );
    assert!(
        backup::create(&dirs.data, &dirs.to, 0, day(9))
            .await
            .is_err()
    );
    assert_eq!(dirs.listed().len(), 4);
}

/// Else a wrong path gives a backup of nothing.
#[tokio::test]
async fn without_a_database_there_is_no_backup() {
    let dirs = Dirs::new("none");
    std::fs::create_dir(&dirs.data).unwrap();
    assert!(
        backup::create(&dirs.data, &dirs.to, 7, day(0))
            .await
            .is_err()
    );
    assert!(!dirs.data.join("incus-ui.db").exists());
    assert!(dirs.listed().iter().all(|n| n.starts_with(".unfinished")));
}
