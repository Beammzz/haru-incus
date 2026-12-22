//! Image references such as `docker.io/library/redis:7`.

use std::fmt;

/// A checked `registry/repo:tag`. Whether the hub knows the registry is the
/// caller's job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    pub registry: String,
    pub repo: String,
    pub tag: String,
}

impl ImageRef {
    pub fn new(registry: &str, repo: &str, tag: &str) -> Option<ImageRef> {
        let repo = if registry == "docker.io" && !repo.contains('/') && !repo.is_empty() {
            format!("library/{repo}")
        } else {
            repo.to_owned()
        };
        let valid = is_registry(registry)
            && repo.len() <= 255
            && repo.split('/').all(is_repo_part)
            && is_tag(tag);
        valid.then(|| ImageRef {
            registry: registry.to_owned(),
            repo,
            tag: tag.to_owned(),
        })
    }

    /// Read back what [`Display`](fmt::Display) writes.
    pub fn parse(text: &str) -> Option<ImageRef> {
        let (registry, rest) = text.split_once('/')?;
        let (repo, tag) = rest.rsplit_once(':')?;
        Self::new(registry, repo, tag)
    }

    /// The image pinned to `digest`, without the registry.
    pub fn alias(&self, digest: &str) -> String {
        format!("{}:{}@{digest}", self.repo, self.tag)
    }
}

impl fmt::Display for ImageRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}:{}", self.registry, self.repo, self.tag)
    }
}

fn is_registry(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:".contains(&b))
}

/// `[a-z0-9]+(?:(?:\.|_|__|-+)[a-z0-9]+)*`
fn is_repo_part(part: &str) -> bool {
    let alnum = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    part.starts_with(alnum)
        && part.ends_with(alnum)
        && part
            .split(alnum)
            .all(|sep| matches!(sep, "" | "." | "_" | "__") || sep.bytes().all(|b| b == b'-'))
}

/// `[A-Za-z0-9_][A-Za-z0-9._-]{0,127}`
fn is_tag(tag: &str) -> bool {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    tag.len() <= 128
        && tag.bytes().next().is_some_and(word)
        && tag.bytes().all(|b| word(b) || b == b'.' || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(registry: &str, repo: &str, tag: &str) -> String {
        ImageRef::new(registry, repo, tag).unwrap().to_string()
    }

    #[test]
    fn docker_short_names_get_library() {
        assert_eq!(
            shown("docker.io", "redis", "7"),
            "docker.io/library/redis:7"
        );
        assert_eq!(
            shown("docker.io", "grafana/grafana", "latest"),
            "docker.io/grafana/grafana:latest"
        );
        assert_eq!(shown("ghcr.io", "redis", "7"), "ghcr.io/redis:7");
    }

    #[test]
    fn display_and_parse_round_trip() {
        let longest_tag = format!("v{}", "1".repeat(127));
        for (registry, repo, tag) in [
            ("docker.io", "redis", "7"),
            ("ghcr.io", "owner/a.b_c__d--e/f", "_1.2-rc"),
            ("ghcr.io", "owner/app", longest_tag.as_str()),
        ] {
            let image = ImageRef::new(registry, repo, tag).unwrap();
            assert_eq!(ImageRef::parse(&image.to_string()), Some(image));
        }
        for text in ["redis:7", "docker.io/redis", "/redis:7", "docker.io/:7"] {
            assert_eq!(ImageRef::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn alias_pins_the_digest() {
        let digest = format!("sha256:{}", "a".repeat(64));
        let image = ImageRef::new("docker.io", "redis", "7").unwrap();
        assert_eq!(image.alias(&digest), format!("library/redis:7@{digest}"));
    }

    #[test]
    fn bad_refs_are_refused() {
        let long_repo = "a".repeat(256);
        for repo in [
            "Redis",
            "a//b",
            "../x",
            "a b",
            "x@sha256:1",
            "",
            "a/",
            "-a",
            "a.",
            "a..b",
            "a___b",
            long_repo.as_str(),
        ] {
            assert_eq!(ImageRef::new("ghcr.io", repo, "1"), None, "{repo:?}");
        }
        let long_tag = "a".repeat(129);
        for tag in ["", ".x", "-x", "a/b", "a:b", long_tag.as_str()] {
            assert_eq!(ImageRef::new("ghcr.io", "app", tag), None, "{tag:?}");
        }
        for registry in ["", "ghcr.io/x", "a b"] {
            assert_eq!(ImageRef::new(registry, "app", "1"), None, "{registry:?}");
        }
    }
}
