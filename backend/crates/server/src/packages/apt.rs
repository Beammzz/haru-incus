//! Debian and Ubuntu: their `madison` lookups, several names at once.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::de::IgnoredAny;
use tokio::time::Instant;
use url::Url;

use super::{Answers, TIMEOUT};
use crate::fetch::{Fetch, FetchError};

const MAX_REPLY: usize = 1024 * 1024;
const KEPT: Duration = Duration::from_secs(60 * 60);
/// How many answers are kept: names come from the client, so they could be any.
const MAX_KEPT: usize = 10_000;
/// In every release, and asked along: a release the lookup doesn't know looks
/// just like one without the packages.
const ALWAYS_THERE: &str = "apt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Distro {
    Debian,
    Ubuntu,
}

/// Distro, release, architecture and name.
type Key = (Distro, String, String, String);

pub struct Apt {
    debian: Url,
    ubuntu: Url,
    fetch: Arc<Fetch>,
    /// Answers and until when they hold. Never locked over a lookup, so a slow
    /// one holds up nobody else.
    kept: Mutex<HashMap<Key, (Option<String>, Instant)>>,
}

impl Apt {
    pub fn new(debian: Url, ubuntu: Url, fetch: Arc<Fetch>) -> Self {
        Self {
            debian,
            ubuntu,
            fetch,
            kept: Mutex::default(),
        }
    }

    pub async fn check(
        &self,
        distro: Distro,
        release: &str,
        arch: &str,
        names: &[&str],
    ) -> Answers {
        let key = |name: &str| (distro, release.to_owned(), arch.to_owned(), name.to_owned());
        let mut answers = Answers::new();
        let mut ask = Vec::new();
        {
            let kept = self.kept.lock().unwrap();
            let now = Instant::now();
            for &name in names {
                match kept.get(&key(name)) {
                    Some((version, until)) if now < *until => {
                        answers.insert(name.to_owned(), version.clone());
                    }
                    _ => ask.push(name),
                }
            }
        }
        if ask.is_empty() {
            return answers;
        }
        let mut send = ask.clone();
        if !send.contains(&ALWAYS_THERE) {
            send.push(ALWAYS_THERE);
        }
        match self.look_up(distro, release, arch, &send).await {
            Ok(mut versions) => {
                let known = versions.contains_key(ALWAYS_THERE);
                let mut kept = self.kept.lock().unwrap();
                let now = Instant::now();
                kept.retain(|_, (_, until)| now < *until);
                if kept.len() + ask.len() > MAX_KEPT {
                    kept.clear();
                }
                for name in ask {
                    let version = versions.remove(name);
                    if version.is_none() && !known {
                        continue;
                    }
                    kept.insert(key(name), (version.clone(), now + KEPT));
                    answers.insert(name.to_owned(), version);
                }
            }
            Err(err) => tracing::warn!("package check, {distro:?}: {err}"),
        }
        answers
    }

    /// The versions of those of `names` that the distro has.
    async fn look_up(
        &self,
        distro: Distro,
        release: &str,
        arch: &str,
        names: &[&str],
    ) -> Result<HashMap<String, String>, FetchError> {
        // `+` separates the names, so one inside a name is escaped.
        let package = names
            .iter()
            .map(|name| name.replace('+', "%2B"))
            .collect::<Vec<_>>()
            .join("+");
        let (base, path, query) = match distro {
            Distro::Debian => (
                &self.debian,
                "/madison",
                format!("package={package}&s={release}&a={arch},all&f=json"),
            ),
            Distro::Ubuntu => (
                &self.ubuntu,
                "/~ubuntu-archive/madison.cgi",
                format!("package={package}&s={release},{release}-updates&a={arch},all&text=on"),
            ),
        };
        let mut url = base.join(path).map_err(|_| FetchError::BadReply)?;
        url.set_query(Some(&query));
        let body = self.fetch.get(&url, MAX_REPLY, TIMEOUT).await?;
        match distro {
            Distro::Debian => debian(&body),
            Distro::Ubuntu => ubuntu(&body),
        }
        .ok_or(FetchError::BadReply)
    }
}

/// `[{name: {suite: {version: {...}}}}]`, or `[]`.
fn debian(body: &[u8]) -> Option<HashMap<String, String>> {
    type Suites = BTreeMap<String, BTreeMap<String, IgnoredAny>>;
    let reply: Vec<HashMap<String, Suites>> = serde_json::from_slice(body).ok()?;
    let versions = reply.into_iter().flatten().filter_map(|(name, suites)| {
        let version = suites.into_values().flat_map(BTreeMap::into_keys).last()?;
        Some((name, version))
    });
    Some(versions.collect())
}

/// Lines of `name | version | suite | arch`, the newest suite last. Anything
/// else is not an answer.
fn ubuntu(body: &[u8]) -> Option<HashMap<String, String>> {
    std::str::from_utf8(body)
        .ok()?
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let fields: Vec<&str> = line.split('|').map(str::trim).collect();
            let [name, version, _suite, _arch] = fields[..] else {
                return None;
            };
            Some((name.to_owned(), version.to_owned()))
        })
        .collect()
}
