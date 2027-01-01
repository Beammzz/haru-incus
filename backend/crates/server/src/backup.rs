//! `incus-ui admin backup`: a copy of everything that can't be made again, the
//! database and the hub's identity, while the hub runs.

use std::fs::{DirBuilder, File};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, bail};
use sqlx::ConnectOptions as _;
use sqlx::sqlite::SqliteConnectOptions;
use time::OffsetDateTime;

use crate::agents::identity::{CERT_FILE, KEY_FILE};
use crate::db::FILE_NAME;

/// Of the directories that hold one backup each.
const PREFIX: &str = "incus-ui-";
/// The same for one that isn't complete.
const UNFINISHED: &str = ".unfinished-";

/// Copy what is in `data_dir` into a new directory in `to`, and keep the newest
/// `keep` backups there. The copy is made under another name first, so one with
/// its final name is whole.
pub async fn create(
    data_dir: &Path,
    to: &Path,
    keep: usize,
    now: SystemTime,
) -> anyhow::Result<PathBuf> {
    if keep == 0 {
        bail!("keep at least one backup");
    }
    let name = format!("{PREFIX}{}", stamp(now));
    let done = to.join(&name);
    if done.exists() {
        bail!("{} exists already", done.display());
    }
    clear_unfinished(to)?;
    let dir = to.join(format!("{UNFINISHED}{name}"));
    DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    copy_database(&data_dir.join(FILE_NAME), &dir.join(FILE_NAME)).await?;
    for file in [CERT_FILE, KEY_FILE] {
        let (from, copy) = (data_dir.join(file), dir.join(file));
        // The modes come along.
        std::fs::copy(&from, &copy).with_context(|| format!("copying {}", from.display()))?;
        sync(&copy)?;
    }
    sync(&dir)?;
    std::fs::rename(&dir, &done).with_context(|| format!("naming {}", done.display()))?;
    sync(to)?;
    prune(to, keep)?;
    Ok(done)
}

/// As text that sorts by time: `20270101T033000Z`.
fn stamp(now: SystemTime) -> String {
    let t = OffsetDateTime::from(now);
    format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}

/// SQLite writes the copy itself: the files of a database in use aren't one.
async fn copy_database(from: &Path, to: &Path) -> anyhow::Result<()> {
    let options = |path: &Path| SqliteConnectOptions::new().filename(path);
    let mut db = options(from)
        .connect()
        .await
        .with_context(|| format!("opening {}", from.display()))?;
    let path = to.to_str().context("the path isn't UTF-8")?;
    sqlx::query("VACUUM INTO ?")
        .bind(path)
        .execute(&mut db)
        .await
        .with_context(|| format!("copying {}", from.display()))?;
    std::fs::set_permissions(to, std::fs::Permissions::from_mode(0o600))?;
    let mut copy = options(to).connect().await?;
    let found: String = sqlx::query_scalar("PRAGMA quick_check(1)")
        .fetch_one(&mut copy)
        .await
        .context("checking the copy")?;
    if found != "ok" {
        bail!("the copy of the database is damaged: {found}");
    }
    sync(to)
}

fn sync(path: &Path) -> anyhow::Result<()> {
    File::open(path)
        .and_then(|file| file.sync_all())
        .with_context(|| format!("writing {}", path.display()))
}

/// The names in `dir` that start with `prefix`, sorted.
fn names(dir: &Path, prefix: &str) -> anyhow::Result<Vec<String>> {
    let entries = std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
    let mut names = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        names.extend(
            name.to_str()
                .filter(|n| n.starts_with(prefix))
                .map(str::to_owned),
        );
    }
    names.sort_unstable();
    Ok(names)
}

/// What a backup that was cut off has left.
fn clear_unfinished(dir: &Path) -> anyhow::Result<()> {
    for name in names(dir, &format!("{UNFINISHED}{PREFIX}"))? {
        remove(&dir.join(name))?;
    }
    Ok(())
}

fn prune(dir: &Path, keep: usize) -> anyhow::Result<()> {
    let is_stamp = |s: &str| {
        s.len() == 16
            && s.ends_with('Z')
            && s.bytes().all(|b| b.is_ascii_digit() || b"TZ".contains(&b))
    };
    let mut all = names(dir, PREFIX)?;
    // Nothing that a person may have put there.
    all.retain(|name| name.strip_prefix(PREFIX).is_some_and(is_stamp));
    for name in &all[..all.len().saturating_sub(keep)] {
        remove(&dir.join(name))?;
    }
    Ok(())
}

fn remove(dir: &Path) -> anyhow::Result<()> {
    std::fs::remove_dir_all(dir).with_context(|| format!("removing {}", dir.display()))
}
