//! The steps an OCI job takes on a host's Incus, shared by create and update.

use serde_json::{Map, Value, json};

use crate::app::AppState;
use crate::incus::{self, IncusError};
use crate::oci::image::ImageRef;

/// Config keys Incus copies from the image into a new instance.
const IMAGE_KEYS: [&str; 4] = ["oci.entrypoint", "oci.cwd", "oci.uid", "oci.gid"];

/// The host a job works on.
pub struct Target {
    pub state: AppState,
    pub host: String,
    /// Env values to take out of Incus's error texts, longest first.
    secrets: Vec<String>,
}

impl Target {
    pub fn new(state: AppState, host: String) -> Target {
        Target {
            state,
            host,
            secrets: Vec::new(),
        }
    }

    /// From here on, errors show `***` for the values of the `environment.*`
    /// keys of `config`: Incus quotes them in some, and they must not reach a
    /// job message or the log.
    pub fn hide_env(&mut self, config: &Map<String, Value>) {
        for (key, value) in config {
            let Some(value) = value.as_str() else {
                continue;
            };
            if !key.starts_with("environment.") || value.is_empty() {
                continue;
            }
            // Also as it looks between quotes, with `"` and `\` escaped.
            let quoted = Value::from(value).to_string();
            self.secrets.push(quoted[1..quoted.len() - 1].to_owned());
            self.secrets.push(value.to_owned());
        }
        self.secrets
            .sort_by_key(|secret| std::cmp::Reverse(secret.len()));
    }

    /// One request to the host's Incus, waiting for the operation if it
    /// starts one.
    pub async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value, IncusError> {
        incus::call(&self.state.registry, &self.host, method, path, body)
            .await
            .map_err(|mut e| {
                for secret in &self.secrets {
                    e.message = e.message.replace(secret, "***");
                }
                e
            })
    }

    /// Delete something while cleaning up: a failure is only logged.
    pub async fn discard(&self, path: &str) {
        if let Err(e) = self.call("DELETE", path, None).await {
            tracing::warn!("cleaning up: DELETE {path} on host {}: {e}", self.host);
        }
    }

    /// Delete the cached images of `image`'s repo at another digest. Incus
    /// takes an image with the same layers for the one it has, even when its
    /// entrypoint or env changed. A failure is only logged.
    pub async fn evict(&self, image: &ImageRef, server: &str, digest: &str) {
        let images = match self.call("GET", "/1.0/images?recursion=1", None).await {
            Ok(images) => images,
            Err(e) => {
                tracing::warn!("listing images on host {}: {e}", self.host);
                return;
            }
        };
        for record in images.as_array().into_iter().flatten() {
            let Some(fingerprint) = record["fingerprint"].as_str() else {
                continue;
            };
            if is_stale(record, image, server, digest) {
                self.discard(&format!("/1.0/images/{fingerprint}")).await;
            }
        }
    }

    /// Create the instance `name` from `image` at `digest`, stopped, with the
    /// `user.incusui.*` keys, and give its record. On an error nothing of it is
    /// left (as far as the host allows).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_stopped(
        &self,
        name: &str,
        mut config: Map<String, Value>,
        devices: Value,
        profiles: Value,
        description: &str,
        image: &ImageRef,
        server: &str,
        digest: &str,
    ) -> Result<Value, IncusError> {
        config.insert("user.incusui.image".into(), image.to_string().into());
        config.insert("user.incusui.digest".into(), digest.into());
        let body = json!({
            "name": name,
            "description": description,
            "profiles": profiles,
            "config": config,
            "devices": devices,
            "source": {
                "type": "image", "mode": "pull", "protocol": "oci",
                "server": server, "alias": image.alias(digest),
            },
        });
        // Not cleaned up if this fails: the name may be someone else's.
        self.call("POST", "/1.0/instances", Some(body)).await?;
        match self.record_defaults(name, &config).await {
            Ok(record) => Ok(record),
            Err(e) => {
                self.discard(&format!("/1.0/instances/{name}")).await;
                Err(e)
            }
        }
    }

    /// Write `user.incusui.defaults`: what Incus filled in from the image.
    async fn record_defaults(
        &self,
        name: &str,
        sent: &Map<String, Value>,
    ) -> Result<Value, IncusError> {
        let path = format!("/1.0/instances/{name}");
        let record = self.call("GET", &path, None).await?;
        let defaults: Map<String, Value> = IMAGE_KEYS
            .into_iter()
            .filter(|key| !sent.contains_key(*key))
            .filter_map(|key| Some((key.to_owned(), record["config"].get(key)?.clone())))
            .collect();
        let body =
            json!({"config": {"user.incusui.defaults": Value::Object(defaults).to_string()}});
        self.call("PATCH", &path, Some(body)).await?;
        Ok(record)
    }
}

/// A cached OCI image of the same repo on the same server, at another digest.
fn is_stale(record: &Value, image: &ImageRef, server: &str, digest: &str) -> bool {
    let Some(id) = record["properties"]["id"].as_str() else {
        return false;
    };
    // An image pulled from the command line may have a short name.
    let repo = id
        .split([':', '@'])
        .next()
        .and_then(|repo| ImageRef::new(&image.registry, repo, &image.tag));
    record["cached"] == true
        && record["properties"]["type"] == "oci"
        && record["update_source"]["server"] == server
        && repo.is_some_and(|other| other.repo == image.repo)
        && !id.ends_with(digest)
}
