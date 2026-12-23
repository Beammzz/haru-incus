//! Alpine has no lookup, so the hub reads the package indexes of a release and
//! keeps the names and versions.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flate2::read::MultiGzDecoder;
use tokio::sync::watch;
use tokio::time::Instant;
use url::Url;

use super::{Answers, TIMEOUT};
use crate::fetch::{Fetch, FetchError};

const MAX_PACKED: usize = 16 * 1024 * 1024;
const MAX_UNPACKED: u64 = 64 * 1024 * 1024;
const KEPT: Duration = Duration::from_secs(6 * 60 * 60);

/// Version by name.
type Index = HashMap<String, String>;

/// A read of one index: `None` while it runs, then the index and until when it
/// holds, or `Some(None)` if it failed.
type Reading = watch::Receiver<Option<Option<(Arc<Index>, Instant)>>>;

/// Release, architecture and repository.
type Key = (String, String, &'static str);

pub struct Alpine {
    base: Url,
    fetch: Arc<Fetch>,
    reads: Mutex<HashMap<Key, Reading>>,
}

impl Alpine {
    pub fn new(base: Url, fetch: Arc<Fetch>) -> Self {
        Self {
            base,
            fetch,
            reads: Mutex::default(),
        }
    }

    pub async fn check(&self, release: &str, arch: &str, names: &[&str]) -> Answers {
        let (main, community) = tokio::join!(
            self.index(release, arch, "main"),
            self.index(release, arch, "community"),
        );
        let both = main.is_some() && community.is_some();
        let mut answers = Answers::new();
        for &name in names {
            let version = [&main, &community]
                .into_iter()
                .flatten()
                .find_map(|index| index.get(name));
            // Without both, a name not found may be in the other one.
            if version.is_some() || both {
                answers.insert(name.to_owned(), version.cloned());
            }
        }
        answers
    }

    /// The index, kept, being read by someone else, or read now. The read runs
    /// by itself, so it goes on when the caller who started it leaves.
    async fn index(&self, release: &str, arch: &str, repo: &'static str) -> Option<Arc<Index>> {
        let mut read = {
            let mut reads = self.reads.lock().unwrap();
            let now = Instant::now();
            reads.retain(|_, read| match &*read.borrow() {
                // An error means that the reader is gone.
                None => read.has_changed().is_ok(),
                Some(done) => done.as_ref().is_some_and(|(_, until)| now < *until),
            });
            let key = (release.to_owned(), arch.to_owned(), repo);
            reads
                .entry(key)
                .or_insert_with(|| self.start(release, arch, repo))
                .clone()
        };
        let done = read.wait_for(Option::is_some).await.ok()?;
        let (index, _) = done.as_ref()?.as_ref()?;
        Some(index.clone())
    }

    fn start(&self, release: &str, arch: &str, repo: &str) -> Reading {
        let (done, read) = watch::channel(None);
        let version = if release == "edge" { "" } else { "v" };
        let path = format!("/alpine/{version}{release}/{repo}/{arch}/APKINDEX.tar.gz");
        let url = self.base.join(&path);
        let fetch = self.fetch.clone();
        tokio::spawn(async move {
            let index = match url {
                Ok(url) => download(&fetch, &url).await,
                Err(_) => Err(FetchError::BadReply),
            };
            let index = match index {
                Ok(index) => Some((Arc::new(index), Instant::now() + KEPT)),
                Err(err) => {
                    tracing::warn!("package check, {path}: {err}");
                    None
                }
            };
            done.send_replace(Some(index));
        });
        read
    }
}

async fn download(fetch: &Fetch, url: &Url) -> Result<Index, FetchError> {
    let packed = fetch.get(url, MAX_PACKED, TIMEOUT).await?;
    tokio::task::spawn_blocking(move || parse(&packed))
        .await
        .map_err(|_| FetchError::BadReply)?
}

/// The `P:` and `V:` lines of an `APKINDEX.tar.gz`: several gzip members, which
/// together are a tar. An index without any package is refused.
fn parse(packed: &[u8]) -> Result<Index, FetchError> {
    let mut text = BufReader::new(MultiGzDecoder::new(packed).take(MAX_UNPACKED + 1));
    let mut index = Index::new();
    let (mut line, mut name, mut unpacked) = (Vec::new(), None, 0);
    loop {
        line.clear();
        let read = text
            .read_until(b'\n', &mut line)
            .map_err(|_| FetchError::BadReply)?;
        if read == 0 {
            break;
        }
        unpacked += read as u64;
        if unpacked > MAX_UNPACKED {
            return Err(FetchError::TooLarge);
        }
        // A tar header, padded with zeros, can be in front.
        let line = line.rsplit(|&b| b == 0).next().unwrap_or_default();
        let line = String::from_utf8_lossy(line);
        if let Some(value) = line.strip_prefix("P:") {
            name = Some(value.trim_end().to_owned());
        } else if let Some(value) = line.strip_prefix("V:")
            && let Some(name) = name.take()
        {
            index.insert(name, value.trim_end().to_owned());
        }
    }
    if index.is_empty() {
        return Err(FetchError::BadReply);
    }
    Ok(index)
}
