//! Who may write to an instance: a swap, a rename, a copy or an import has its
//! names for itself, a publish of an instance has its name, and any number of other writes
//! may share one. In memory, by host and name.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{Notify, OwnedMutexGuard};
use tokio::time::{Instant, timeout, timeout_at};

use crate::error::ApiError;

/// How long a request waits for [`Locks::host_wide`]: less than the app waits
/// for an answer.
pub const TURN_WAIT: Duration = Duration::from_secs(10);

/// A host's id and an instance name.
type Key = (String, String);

#[derive(Default)]
struct Entry {
    /// The [`WriteGuard`]s on it.
    writes: usize,
    /// A [`Claim`] has it: no other gets it.
    claimed: bool,
    /// That claim also keeps new writes out.
    locked: bool,
    /// Whose that claim is.
    holder: Holder,
    /// The one write on it is a publish, which lets no other in.
    publishing: bool,
}

/// What a [`Claim`] is for.
#[derive(Default, Clone, Copy)]
enum Holder {
    #[default]
    Swap,
    Rename,
    Copy,
    Import,
}

impl Entry {
    /// What the one is told who wants a name that a [`Claim`] has.
    fn taken(&self) -> ApiError {
        match self.holder {
            Holder::Swap => ApiError::SWAP_RUNNING,
            Holder::Rename => ApiError::RENAMING,
            Holder::Copy => ApiError::COPYING,
            Holder::Import => ApiError::IMPORTING,
        }
    }
}

/// `<name>`, and the names of its two versions.
fn versions(name: &str) -> [String; 3] {
    [
        name.to_owned(),
        format!("{name}-old"),
        format!("{name}-new"),
    ]
}

#[derive(Default)]
pub struct Locks {
    /// Only names something holds.
    entries: Mutex<HashMap<Key, Entry>>,
    /// A write has ended.
    ended: Notify,
    /// See [`Locks::attaching`]. One for each host that had an attach.
    attaching: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// See [`Locks::host_wide`]. One for each host that had such a job.
    host_wide: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Locks {
    /// For a write job on `name`, from before it is spawned until it ends.
    /// `409 conflict` while a swap, a rename or a copy has locked the name, or a
    /// publish has it.
    pub fn write(self: &Arc<Self>, host: &str, name: &str) -> Result<WriteGuard, ApiError> {
        let key = (host.to_owned(), name.to_owned());
        let mut entries = self.entries.lock().unwrap();
        if entries.get(&key).is_some_and(|entry| entry.publishing) {
            return Err(ApiError::PUBLISHING);
        }
        if let Some(entry) = entries.get(&key).filter(|entry| entry.locked) {
            return Err(entry.taken());
        }
        entries.entry(key.clone()).or_default().writes += 1;
        drop(entries);
        Ok(WriteGuard {
            locks: self.clone(),
            key,
        })
    }

    /// The [`Locks::write`] of a job that publishes the instance `name` as it
    /// is, whose disk nothing may change meanwhile: it has the name to itself.
    /// `409 conflict`, never a wait, while a swap, a rename or a copy has the
    /// name or a write runs on it.
    pub fn publish(self: &Arc<Self>, host: &str, name: &str) -> Result<WriteGuard, ApiError> {
        let key = (host.to_owned(), name.to_owned());
        let mut entries = self.entries.lock().unwrap();
        if let Some(entry) = entries.get(&key) {
            return Err(if entry.publishing {
                ApiError::PUBLISHING
            } else if entry.claimed {
                entry.taken()
            } else {
                ApiError::WRITE_RUNNING
            });
        }
        let entry = entries.entry(key.clone()).or_default();
        entry.writes = 1;
        entry.publishing = true;
        drop(entries);
        Ok(WriteGuard {
            locks: self.clone(),
            key,
        })
    }

    /// Held by a job that attaches a volume on `host`, from reading which
    /// device names are taken until one more is. A [`WriteGuard`] is shared, so
    /// it doesn't do that.
    pub fn attaching(&self, host: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut hosts = self.attaching.lock().unwrap();
        hosts.entry(host.to_owned()).or_default().clone()
    }

    /// Held by a job on `host` that sets where S3 listens, creates, changes or
    /// deletes a network, makes a bucket, or creates, changes, renames or
    /// deletes a profile, from its first read to its last write: S3 follows the
    /// address of a bridge, a bucket's name is free on the whole host or not at
    /// all, and what a change of a profile reaches depends on the other profiles,
    /// by their names, and on the instances.
    ///
    /// So it is also held by what changes which profiles an instance has or
    /// what it sets itself: a save of it, from its first read on, a restore and
    /// a move to another project.
    ///
    /// The jobs named first take no other lock, neither before nor while they
    /// have this one. What needs more takes this one last, after a
    /// [`WriteGuard`], a [`Claim`] or [`Locks::attaching`], so nothing that has
    /// this one waits for one of those.
    pub fn host_wide(&self, host: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut hosts = self.host_wide.lock().unwrap();
        hosts.entry(host.to_owned()).or_default().clone()
    }

    /// [`Locks::host_wide`] for a request, which gives up after `wait`: a job
    /// may have it for an hour, and the app would stop waiting for the answer
    /// without knowing whether the save still happens. A job just locks it.
    pub async fn host_turn(
        &self,
        host: &str,
        wait: Duration,
    ) -> Result<OwnedMutexGuard<()>, ApiError> {
        timeout(wait, self.host_wide(host).lock_owned())
            .await
            .map_err(|_| ApiError::TURN_TAKEN)
    }

    /// For an update of `name`: `<name>-old` and `<name>-new` are locked, but
    /// `name` itself only from [`Claim::lock_container`] on.
    pub fn claim_update(self: &Arc<Self>, host: &str, name: &str) -> Result<Claim, ApiError> {
        let [name, old, new] = versions(name);
        let names = vec![(name, false), (old, true), (new, true)];
        self.claim(host, names, Holder::Swap)
    }

    /// For a rollback of `name`: all three names are locked.
    pub fn claim_rollback(self: &Arc<Self>, host: &str, name: &str) -> Result<Claim, ApiError> {
        let names = versions(name).map(|name| (name, true));
        self.claim(host, names.to_vec(), Holder::Swap)
    }

    /// For a rename of `name` to `to`: both, and the names of their versions,
    /// are locked.
    pub fn claim_rename(
        self: &Arc<Self>,
        host: &str,
        name: &str,
        to: &str,
    ) -> Result<Claim, ApiError> {
        let mut names = versions(name).to_vec();
        // One may be a version of the other, and a name is let go of only once.
        for to in versions(to) {
            if !names.contains(&to) {
                names.push(to);
            }
        }
        let names = names.into_iter().map(|name| (name, true)).collect();
        self.claim(host, names, Holder::Rename)
    }

    /// For a copy of `source` that is to be `name`: that and the names of its
    /// versions are locked. `source` isn't, also where it is one of them: the
    /// copy writes to it as any other job does, with [`Locks::write`].
    pub fn claim_copy(
        self: &Arc<Self>,
        host: &str,
        name: &str,
        source: &str,
    ) -> Result<Claim, ApiError> {
        let names = versions(name).into_iter().filter(|name| name != source);
        let names = names.map(|name| (name, true)).collect();
        self.claim(host, names, Holder::Copy)
    }

    /// For an import that is to be `name`: that and the names of its versions
    /// are locked.
    pub fn claim_import(self: &Arc<Self>, host: &str, name: &str) -> Result<Claim, ApiError> {
        let names = versions(name).map(|name| (name, true));
        self.claim(host, names.to_vec(), Holder::Import)
    }

    /// Take `names`, each with whether new writes are kept out. `409 conflict`,
    /// with nothing taken, if a publish or another claim has one of them or a
    /// write runs on one to lock.
    fn claim(
        self: &Arc<Self>,
        host: &str,
        names: Vec<(String, bool)>,
        holder: Holder,
    ) -> Result<Claim, ApiError> {
        let keys: Vec<(Key, bool)> = (names.into_iter())
            .map(|(name, locked)| ((host.to_owned(), name), locked))
            .collect();
        let mut entries = self.entries.lock().unwrap();
        let held = || keys.iter().filter_map(|(key, _)| entries.get(key));
        if held().any(|entry| entry.publishing) {
            return Err(ApiError::PUBLISHING);
        }
        if let Some(entry) = held().find(|entry| entry.claimed) {
            return Err(entry.taken());
        }
        let is_written = |(key, locked): &(Key, bool)| {
            *locked && entries.get(key).is_some_and(|entry| entry.writes > 0)
        };
        if keys.iter().any(is_written) {
            return Err(ApiError::WRITE_RUNNING);
        }
        for (key, locked) in &keys {
            let entry = entries.entry(key.clone()).or_default();
            entry.claimed = true;
            entry.locked = *locked;
            entry.holder = holder;
        }
        drop(entries);
        Ok(Claim {
            locks: self.clone(),
            keys: keys.into_iter().map(|(key, _)| key).collect(),
        })
    }

    /// Change the entry of `key`, and forget it if nothing holds it any more.
    fn release(&self, key: &Key, change: impl FnOnce(&mut Entry)) {
        let mut entries = self.entries.lock().unwrap();
        if let Some(entry) = entries.get_mut(key) {
            change(entry);
            if entry.writes == 0 && !entry.claimed {
                entries.remove(key);
            }
        }
    }
}

/// The right to write to one instance, or to publish it, until it is dropped.
pub struct WriteGuard {
    locks: Arc<Locks>,
    key: Key,
}

impl Drop for WriteGuard {
    fn drop(&mut self) {
        self.locks.release(&self.key, |entry| {
            entry.writes -= 1;
            // A publish is the only write there is.
            entry.publishing = false;
        });
        self.locks.ended.notify_waiters();
    }
}

/// The right to swap, rename or move one instance, or to make a copy, until it
/// is dropped.
pub struct Claim {
    locks: Arc<Locks>,
    /// `<name>` first, then `<name>-old` and `<name>-new`; for a rename also
    /// those of the new name, and what it took with [`Claim::also`]. A copy has
    /// those of its new name, without its source.
    keys: Vec<Key>,
}

impl Claim {
    /// Take `name` too, which a rename or a move to a pool finds that it has
    /// to write.
    pub fn also(&mut self, name: &str) -> Result<(), ApiError> {
        if self.keys.iter().any(|(_, held)| held == name) {
            return Ok(());
        }
        let host = self.keys[0].0.clone();
        let more = vec![(name.to_owned(), true)];
        // For what the rest of the claim is for.
        let entries = self.locks.entries.lock().unwrap();
        let holder = entries.get(&self.keys[0]).map(|entry| entry.holder);
        drop(entries);
        let mut more = (self.locks).claim(&host, more, holder.unwrap_or_default())?;
        self.keys.append(&mut more.keys);
        Ok(())
    }

    /// Keep new writes off the container too, and wait up to `wait` for those
    /// that run on it. False if they didn't end in time; it stays locked.
    pub async fn lock_container(&self, wait: Duration) -> bool {
        let key = &self.keys[0];
        if let Some(entry) = self.locks.entries.lock().unwrap().get_mut(key) {
            entry.locked = true;
        }
        let deadline = Instant::now() + wait;
        loop {
            // Made before the look, so that an end right after it counts.
            let ended = self.locks.ended.notified();
            let writes = (self.locks.entries.lock().unwrap())
                .get(key)
                .map_or(0, |entry| entry.writes);
            if writes == 0 {
                return true;
            }
            if timeout_at(deadline, ended).await.is_err() {
                return false;
            }
        }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        for key in &self.keys {
            self.locks.release(key, |entry| {
                entry.claimed = false;
                entry.locked = false;
                entry.holder = Holder::default();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_millis(20);

    fn is_free(locks: &Locks) -> bool {
        locks.entries.lock().unwrap().is_empty()
    }

    fn message<T>(result: Result<T, ApiError>) -> String {
        result.err().unwrap().message.into_owned()
    }

    #[test]
    fn a_refused_claim_takes_nothing() {
        let locks = Arc::new(Locks::default());
        for name in ["web-old", "web-new"] {
            let write = locks.write("h", name).unwrap();
            let refused = message(locks.claim_update("h", "web"));
            assert_eq!(refused, ApiError::WRITE_RUNNING.message);
            drop(write);
            assert!(is_free(&locks), "{name}");
        }
        let claim = locks.claim_update("h", "web-old").unwrap();
        let refused = message(locks.claim_rollback("h", "web"));
        assert_eq!(refused, ApiError::SWAP_RUNNING.message);
        // `web-old` is the container of this one, so it isn't locked yet.
        for name in ["web", "web-new", "web-old"] {
            locks.write("h", name).unwrap();
        }
        drop(claim);
        assert!(is_free(&locks));
    }

    #[test]
    fn a_publish_has_the_name_to_itself() {
        let locks = Arc::new(Locks::default());
        let publishing = ApiError::PUBLISHING.message;
        let held = locks.publish("h", "web").unwrap();
        assert_eq!(message(locks.write("h", "web")), publishing);
        assert_eq!(message(locks.publish("h", "web")), publishing);
        // Also a swap that has the name as a version of another.
        assert_eq!(message(locks.claim_update("h", "web")), publishing);
        assert_eq!(message(locks.claim_rollback("h", "web")), publishing);
        locks.write("h", "web-old").unwrap();
        locks.publish("other", "web").unwrap();
        drop(held);
        assert!(is_free(&locks));

        let write = locks.write("h", "web").unwrap();
        let refused = message(locks.publish("h", "web"));
        assert_eq!(refused, ApiError::WRITE_RUNNING.message);
        drop(write);
        let claim = locks.claim_update("h", "web").unwrap();
        let refused = message(locks.publish("h", "web"));
        assert_eq!(refused, ApiError::SWAP_RUNNING.message);
        drop(claim);
        assert!(is_free(&locks));
    }

    #[test]
    fn a_rename_has_both_names_and_their_versions() {
        let locks = Arc::new(Locks::default());
        let renaming = ApiError::RENAMING.message;
        let names = ["web", "web-old", "web-new", "app", "app-old", "app-new"];
        let held = locks.claim_rename("h", "web", "app").unwrap();
        for name in names {
            assert_eq!(message(locks.write("h", name)), renaming, "{name}");
            assert_eq!(message(locks.publish("h", name)), renaming, "{name}");
            assert_eq!(message(locks.claim_update("h", name)), renaming, "{name}");
            let again = locks.claim_rename("h", "db", name);
            assert_eq!(message(again), renaming, "{name}");
        }
        locks.write("h", "db").unwrap();
        locks.write("other", "web").unwrap();
        drop(held);
        assert!(is_free(&locks));

        for name in names {
            let write = locks.write("h", name).unwrap();
            let refused = message(locks.claim_rename("h", "web", "app"));
            assert_eq!(refused, ApiError::WRITE_RUNNING.message, "{name}");
            drop(write);
            assert!(is_free(&locks), "{name}");
        }
        // One name is a version of the other.
        drop(locks.claim_rename("h", "web", "web-old").unwrap());
        assert!(is_free(&locks));
    }

    #[test]
    fn a_rename_can_take_one_more_name() {
        let locks = Arc::new(Locks::default());
        let mut claim = locks.claim_rename("h", "web", "db").unwrap();
        let write = locks.write("h", "app-old").unwrap();
        let refused = message(claim.also("app-old"));
        assert_eq!(refused, ApiError::WRITE_RUNNING.message);
        drop(write);
        claim.also("app-old").unwrap();
        // One it has already.
        claim.also("web-old").unwrap();
        let refused = message(locks.write("h", "app-old"));
        assert_eq!(refused, ApiError::RENAMING.message);
        locks.write("h", "app").unwrap();
        drop(claim);
        assert!(is_free(&locks));
    }

    #[test]
    fn a_copy_has_the_new_name_and_its_versions_but_not_its_source() {
        let locks = Arc::new(Locks::default());
        let copying = ApiError::COPYING.message;
        let source = locks.write("h", "web").unwrap();
        let held = locks.claim_copy("h", "app", "web").unwrap();
        for name in ["app", "app-old", "app-new"] {
            assert_eq!(message(locks.write("h", name)), copying, "{name}");
            assert_eq!(message(locks.publish("h", name)), copying, "{name}");
            assert_eq!(message(locks.claim_update("h", name)), copying, "{name}");
            let again = locks.claim_copy("h", name, "db");
            assert_eq!(message(again), copying, "{name}");
        }
        locks.write("h", "web").unwrap();
        let refused = message(locks.claim_rename("h", "web", "data"));
        assert_eq!(refused, ApiError::WRITE_RUNNING.message);
        drop((held, source));
        assert!(is_free(&locks));

        // The source is a version of the new name: it is left to its write.
        let source = locks.write("h", "db-old").unwrap();
        let held = locks.claim_copy("h", "db", "db-old").unwrap();
        locks.write("h", "db-old").unwrap();
        assert_eq!(message(locks.write("h", "db")), copying);
        drop((held, source));
        assert!(is_free(&locks));

        let write = locks.write("h", "app-new").unwrap();
        let refused = message(locks.claim_copy("h", "app", "web"));
        assert_eq!(refused, ApiError::WRITE_RUNNING.message);
        drop(write);
        assert!(is_free(&locks));
    }

    #[test]
    fn writes_share_a_name_and_the_last_one_frees_it() {
        let locks = Arc::new(Locks::default());
        let (first, second) = (locks.write("h", "web"), locks.write("h", "web"));
        drop(first);
        assert!(locks.claim_rollback("h", "web").is_err());
        drop(second);
        assert!(locks.claim_rollback("h", "web").is_ok());
        assert!(is_free(&locks));
    }

    #[tokio::test]
    async fn locking_the_container_waits_for_its_writes_only() {
        let locks = Arc::new(Locks::default());
        let claim = locks.claim_update("h", "web").unwrap();
        let other = locks.write("h", "api").unwrap();
        let writes = [locks.write("h", "web"), locks.write("h", "web")];
        assert!(!claim.lock_container(WAIT).await);
        assert!(locks.write("h", "web").is_err());
        let ends = async {
            for write in writes {
                tokio::time::sleep(WAIT).await;
                drop(write);
            }
        };
        let (locked, ()) = tokio::join!(claim.lock_container(WAIT * 100), ends);
        assert!(locked);
        drop((claim, other));
        assert!(is_free(&locks));
    }

    /// A write that outlasts the claim doesn't lose its place.
    #[tokio::test]
    async fn a_write_outlives_a_claim_that_gave_up() {
        let locks = Arc::new(Locks::default());
        let claim = locks.claim_update("h", "web").unwrap();
        let write = locks.write("h", "web").unwrap();
        assert!(!claim.lock_container(Duration::ZERO).await);
        drop(claim);
        assert!(locks.claim_rollback("h", "web").is_err());
        drop(write);
        assert!(is_free(&locks));
    }

    #[tokio::test]
    async fn a_job_that_panics_or_is_cut_frees_its_names() {
        let locks = Arc::new(Locks::default());
        let claim = locks.claim_rollback("h", "web").unwrap();
        let write = locks.write("h", "api").unwrap();
        let panics = tokio::spawn(async move {
            let _held = (claim, write);
            tokio::task::yield_now().await;
            panic!("on purpose");
        });
        assert!(panics.await.unwrap_err().is_panic());
        assert!(is_free(&locks));

        let claim = locks.claim_rollback("h", "web").unwrap();
        let write = locks.write("h", "api").unwrap();
        let cut = tokio::spawn(async move {
            let _held = (claim, write);
            std::future::pending::<()>().await;
        });
        tokio::task::yield_now().await;
        cut.abort();
        assert!(cut.await.unwrap_err().is_cancelled());
        assert!(is_free(&locks));
    }
}
