//! Who may write to an instance: a swap has its names for itself, a publish
//! of an instance has its name, and any number of other writes may share one.
//! In memory, by host and name.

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
    /// A swap has it: no other swap gets it.
    claimed: bool,
    /// That swap also keeps new writes out.
    locked: bool,
    /// The one write on it is a publish, which lets no other in.
    publishing: bool,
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
    /// `409 conflict` while a swap has locked the name, or a publish has it.
    pub fn write(self: &Arc<Self>, host: &str, name: &str) -> Result<WriteGuard, ApiError> {
        let key = (host.to_owned(), name.to_owned());
        let mut entries = self.entries.lock().unwrap();
        if entries.get(&key).is_some_and(|entry| entry.publishing) {
            return Err(ApiError::PUBLISHING);
        }
        if entries.get(&key).is_some_and(|entry| entry.locked) {
            return Err(ApiError::SWAP_RUNNING);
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
    /// `409 conflict`, never a wait, while a swap has the name or a write runs
    /// on it.
    pub fn publish(self: &Arc<Self>, host: &str, name: &str) -> Result<WriteGuard, ApiError> {
        let key = (host.to_owned(), name.to_owned());
        let mut entries = self.entries.lock().unwrap();
        if let Some(entry) = entries.get(&key) {
            return Err(if entry.publishing {
                ApiError::PUBLISHING
            } else if entry.claimed {
                ApiError::SWAP_RUNNING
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
        self.claim(host, name, false)
    }

    /// For a rollback of `name`: all three names are locked.
    pub fn claim_rollback(self: &Arc<Self>, host: &str, name: &str) -> Result<Claim, ApiError> {
        self.claim(host, name, true)
    }

    /// `409 conflict`, with nothing taken, if a publish or another swap has one
    /// of the names or a write runs on one to lock.
    fn claim(self: &Arc<Self>, host: &str, name: &str, all: bool) -> Result<Claim, ApiError> {
        let keys = [
            name.to_owned(),
            format!("{name}-old"),
            format!("{name}-new"),
        ]
        .map(|name| (host.to_owned(), name));
        let locked = |i: usize| all || i > 0;
        let mut entries = self.entries.lock().unwrap();
        let held = |i: usize| entries.get(&keys[i]);
        if (0..3).any(|i| held(i).is_some_and(|entry| entry.publishing)) {
            return Err(ApiError::PUBLISHING);
        }
        if (0..3).any(|i| held(i).is_some_and(|entry| entry.claimed)) {
            return Err(ApiError::SWAP_RUNNING);
        }
        if (0..3).any(|i| locked(i) && held(i).is_some_and(|entry| entry.writes > 0)) {
            return Err(ApiError::WRITE_RUNNING);
        }
        for (i, key) in keys.iter().enumerate() {
            let entry = entries.entry(key.clone()).or_default();
            entry.claimed = true;
            entry.locked = locked(i);
        }
        drop(entries);
        Ok(Claim {
            locks: self.clone(),
            keys,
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

/// The right to swap one instance, until it is dropped.
pub struct Claim {
    locks: Arc<Locks>,
    /// `<name>`, `<name>-old` and `<name>-new`.
    keys: [Key; 3],
}

impl Claim {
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
