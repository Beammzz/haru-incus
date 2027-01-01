//! Token storage, UUID target generation, `.rdp` file rendering, and
//! failed-auth rate limiting for the RD Gateway.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteExecutor, SqlitePool};
use tokio::sync::broadcast;
use utoipa::ToSchema;

use crate::app::AppState;
use crate::auth::session;
use crate::incus::{self, segment};
use crate::projects::Project;
use crate::waiting::Waiting;

/// Quick-connect tokens are valid for 5 minutes to establish a tunnel.
pub const QUICK_TTL_SECS: i64 = 5 * 60;
/// Maximum in-memory quick-connect tokens kept at once.
const MAX_QUICK_TOKENS: usize = 256;
/// Failed gateway token checks per client IP before rate-limiting.
const LIMIT_ATTEMPTS: usize = 20;
const LIMIT_WINDOW: Duration = Duration::from_secs(15 * 60);
const REVOKE_CHANNEL_CAP: usize = 64;

/// Broadcast when tokens are revoked so active tunnels end at once.
#[derive(Debug, Clone)]
pub enum RevokeEvent {
    Token(i64),
    Instance {
        host_id: String,
        project: String,
        instance: String,
    },
    Host(String),
    All,
}

impl RevokeEvent {
    pub fn matches(&self, target: &ResolvedToken) -> bool {
        match self {
            RevokeEvent::Token(id) => target.saved_id == Some(*id),
            RevokeEvent::Instance {
                host_id,
                project,
                instance,
            } => {
                target.host_id == *host_id
                    && target.project == *project
                    && target.instance == *instance
            }
            RevokeEvent::Host(host_id) => target.host_id == *host_id,
            RevokeEvent::All => true,
        }
    }
}

/// What a valid PAA token grants access to.
#[derive(Debug, Clone)]
pub struct ResolvedToken {
    /// `Some(id)` for a saved DB token; `None` for a short-lived quick token.
    pub saved_id: Option<i64>,
    /// The token hash of the session that a quick token was made in, and ends
    /// with. `None` for a saved one.
    pub session: Option<String>,
    pub host_id: String,
    pub project: String,
    pub instance: String,
    pub port: u16,
    pub target_uuid: String,
}

impl ResolvedToken {
    pub fn target_hostname(&self) -> String {
        format!("{}.incus", self.target_uuid)
    }

    /// Whether a tunnel that this opened may stay: the saved token is there and
    /// not past its end, or the session of the quick one is. No, if the
    /// database can't say. The five minutes of a quick token are for opening.
    ///
    /// In a task of its own, so dropping this future (the client is gone) never
    /// cuts a query short: the pool would lose the connection.
    pub async fn still_valid(&self, db: &SqlitePool, now: SystemTime) -> bool {
        let (db, saved_id, session) = (db.clone(), self.saved_id, self.session.clone());
        let live = tokio::spawn(async move { is_live(&db, saved_id, session, now).await });
        match live.await.map_err(anyhow::Error::from).flatten() {
            Ok(live) => live,
            Err(e) => {
                tracing::warn!("can't check an rdp token: {e:#}");
                false
            }
        }
    }
}

async fn is_live(
    db: &SqlitePool,
    saved_id: Option<i64>,
    session: Option<String>,
    now: SystemTime,
) -> anyhow::Result<bool> {
    if let Some(id) = saved_id {
        let found = sqlx::query_scalar::<_, i64>(
            "SELECT 1 FROM rdp_tokens \
             WHERE id = ? AND (expires_at IS NULL OR expires_at > ?)",
        )
        .bind(id)
        .bind(session::unix(now))
        .fetch_optional(db)
        .await?;
        return Ok(found.is_some());
    }
    let Some(hash) = session else {
        return Ok(false);
    };
    Ok(session::peek(db, &hash, now).await?.is_some())
}

struct QuickEntry {
    target: ResolvedToken,
    expires_at: i64,
}

/// Metadata for a saved (revocable) `.rdp` token. Never contains the raw secret.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct RdpTokenSummary {
    pub id: i64,
    pub label: String,
    pub port: u16,
    pub target_uuid: String,
    pub created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<i64>,
}

/// Shared in-memory RD Gateway state held on `AppState`.
pub struct RdpState {
    quick: Mutex<HashMap<String, QuickEntry>>,
    revoked: broadcast::Sender<RevokeEvent>,
    limiter: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    /// Gateway connections whose token wasn't checked yet.
    pub waiting: Arc<Waiting>,
}

impl Default for RdpState {
    fn default() -> Self {
        Self {
            quick: Mutex::default(),
            revoked: broadcast::channel(REVOKE_CHANNEL_CAP).0,
            limiter: Mutex::default(),
            waiting: Waiting::new(MAX_WAITING, MAX_WAITING_PER_ADDRESS),
        }
    }
}

/// How many gateway connections may be open before their token is checked, in
/// all and from one address. A client needs one for an instant.
const MAX_WAITING: usize = 64;
const MAX_WAITING_PER_ADDRESS: usize = 8;

/// End the saved files of instances that were deleted or renamed on the host
/// itself. `instances` are the records the host has now. An instance made later
/// under the name of one would else be open to who has its file.
pub async fn revoke_gone(state: &AppState, host_id: &str, instances: &[Value]) {
    let saved: Result<Vec<(String, String)>, _> =
        sqlx::query_as("SELECT DISTINCT project, instance FROM rdp_tokens WHERE host_id = ?")
            .bind(host_id)
            .fetch_all(&state.db)
            .await;
    let saved = match saved {
        Ok(saved) => saved,
        Err(e) => return tracing::warn!("can't read the rdp tokens of host {host_id}: {e}"),
    };
    let is_there = |project: &str, name: &str| {
        instances
            .iter()
            .any(|record| record["name"] == name && Project::of(record).name() == project)
    };
    for (project, name) in saved {
        if is_there(&project, &name) {
            continue;
        }
        let Some(project) = Project::named(&project) else {
            continue;
        };
        // In an update its name is another's for a moment: not while the hub
        // writes to it, and asked again once it can't.
        let Ok(_held) = state.locks.write(host_id, &project.key(&name)) else {
            continue;
        };
        let path = project.path(&format!("/1.0/instances/{}", segment(&name)));
        let record = incus::get(&state.registry, host_id, &path).await;
        if !record.is_err_and(|e| e.http == Some(404)) {
            continue;
        }
        tracing::info!("host {host_id}: {name} is gone, so its saved .rdp files end");
        let gone = [name.as_str()];
        if let Err(e) = (state.rdp)
            .revoke_instances(&state.db, host_id, project.name(), &gone)
            .await
        {
            tracing::warn!("host {host_id}, {name}: {e}");
        }
    }
}

/// Maximum distinct client IP keys tracked in the failed-auth rate limiter.
const MAX_LIMITER_KEYS: usize = 1024;

impl RdpState {
    pub fn subscribe_revokes(&self) -> broadcast::Receiver<RevokeEvent> {
        self.revoked.subscribe()
    }

    pub fn notify_revoke(&self, event: RevokeEvent) {
        self.quick
            .lock()
            .unwrap()
            .retain(|_, entry| !event.matches(&entry.target));
        let _ = self.revoked.send(event);
    }

    /// End every way in to these instances of a project: the saved tokens, the
    /// quick ones and the open tunnels. On an error nothing was revoked.
    pub async fn revoke_instances(
        &self,
        db: &SqlitePool,
        host_id: &str,
        project: &str,
        instances: &[&str],
    ) -> Result<(), String> {
        let gone = async {
            let mut tx = db.begin().await?;
            for instance in instances {
                sqlx::query(
                    "DELETE FROM rdp_tokens WHERE host_id = ? AND project = ? AND instance = ?",
                )
                .bind(host_id)
                .bind(project)
                .bind(instance)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await
        };
        gone.await.map_err(|e: sqlx::Error| {
            tracing::error!("can't revoke rdp tokens: {e}");
            "its saved .rdp files can't be revoked: the hub's database failed".to_owned()
        })?;
        for instance in instances {
            self.notify_revoke(RevokeEvent::Instance {
                host_id: host_id.to_owned(),
                project: project.to_owned(),
                instance: (*instance).to_owned(),
            });
        }
        Ok(())
    }

    /// Mint a 5-minute in-memory quick-connect token, which ends with the
    /// session of this token hash. Returns `(raw_token, target_uuid, expires_at)`.
    pub fn mint_quick(
        &self,
        host_id: String,
        project: String,
        instance: String,
        port: u16,
        now: i64,
        session: String,
    ) -> (String, String, i64) {
        let raw = generate_token("rdp_q_");
        let hash = sha256_hex(&raw);
        let target_uuid = generate_uuid_v4();
        let expires_at = now + QUICK_TTL_SECS;

        let mut map = self.quick.lock().unwrap();
        map.retain(|_, v| v.expires_at > now);
        if map.len() >= MAX_QUICK_TOKENS
            && let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, v)| v.expires_at)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest_key);
        }
        map.insert(
            hash,
            QuickEntry {
                target: ResolvedToken {
                    saved_id: None,
                    session: Some(session),
                    host_id,
                    project,
                    instance,
                    port,
                    target_uuid: target_uuid.clone(),
                },
                expires_at,
            },
        );
        (raw, target_uuid, expires_at)
    }

    /// Check whether `ip` (IPv6 normalized to `/64`) is currently rate-limited for failed gateway auth.
    pub fn is_rate_limited(&self, ip: IpAddr, now: Instant) -> bool {
        let key = crate::auth::limiter::ip_key(ip);
        let mut map = self.limiter.lock().unwrap();
        let Some(entries) = map.get_mut(&key) else {
            return false;
        };
        while entries
            .front()
            .is_some_and(|t| now.duration_since(*t) >= LIMIT_WINDOW)
        {
            entries.pop_front();
        }
        let limited = entries.len() >= LIMIT_ATTEMPTS;
        if entries.is_empty() {
            map.remove(&key);
        }
        limited
    }

    /// Record a failed gateway token attempt for `ip` (IPv6 normalized to `/64`).
    pub fn record_failure(&self, ip: IpAddr, now: Instant) {
        let key = crate::auth::limiter::ip_key(ip);
        let mut map = self.limiter.lock().unwrap();
        map.retain(|_, entries| {
            while entries
                .front()
                .is_some_and(|t| now.duration_since(*t) >= LIMIT_WINDOW)
            {
                entries.pop_front();
            }
            !entries.is_empty()
        });
        if !map.contains_key(&key)
            && map.len() >= MAX_LIMITER_KEYS
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, entries)| entries.back().copied())
                .map(|(k, _)| *k)
        {
            map.remove(&oldest);
        }
        map.entry(key).or_default().push_back(now);
    }

    /// Resolve a raw PAA token from either quick-connect memory or `rdp_tokens`.
    pub async fn resolve_token(
        &self,
        db: &SqlitePool,
        now: i64,
        raw_token: &str,
    ) -> Option<ResolvedToken> {
        if raw_token.is_empty() || raw_token.len() > 256 {
            return None;
        }
        let hash = sha256_hex(raw_token);

        let quick = {
            let mut map = self.quick.lock().unwrap();
            map.retain(|_, v| v.expires_at > now);
            map.get(&hash).map(|entry| entry.target.clone())
        };
        if let Some(target) = quick {
            let now = UNIX_EPOCH + Duration::from_secs(now.max(0) as u64);
            return target.still_valid(db, now).await.then_some(target);
        }

        let row = sqlx::query(
            "SELECT id, host_id, project, instance, port, target_uuid, expires_at \
             FROM rdp_tokens WHERE token_hash = ?",
        )
        .bind(&hash)
        .fetch_optional(db)
        .await
        .ok()??;

        let expires_at: Option<i64> = row.get("expires_at");
        if expires_at.is_some_and(|e| e <= now) {
            return None;
        }

        let id: i64 = row.get("id");
        let port_i64: i64 = row.get("port");
        let port = u16::try_from(port_i64).ok()?;
        let _ = sqlx::query("UPDATE rdp_tokens SET last_used_at = ? WHERE id = ?")
            .bind(now)
            .bind(id)
            .execute(db)
            .await;

        Some(ResolvedToken {
            saved_id: Some(id),
            session: None,
            host_id: row.get("host_id"),
            project: row.get("project"),
            instance: row.get("instance"),
            port,
            target_uuid: row.get("target_uuid"),
        })
    }
}

pub async fn list_tokens(
    db: &SqlitePool,
    host_id: &str,
    project: &str,
    instance: &str,
) -> anyhow::Result<Vec<RdpTokenSummary>> {
    let rows = sqlx::query(
        "SELECT id, label, port, target_uuid, created_at, expires_at, last_used_at \
         FROM rdp_tokens \
         WHERE host_id = ? AND project = ? AND instance = ? \
         ORDER BY created_at DESC, id DESC",
    )
    .bind(host_id)
    .bind(project)
    .bind(instance)
    .fetch_all(db)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| RdpTokenSummary {
            id: row.get("id"),
            label: row.get("label"),
            port: row.get::<i64, _>("port") as u16,
            target_uuid: row.get("target_uuid"),
            created_at: row.get("created_at"),
            expires_at: row.get("expires_at"),
            last_used_at: row.get("last_used_at"),
        })
        .collect())
}

#[allow(clippy::too_many_arguments)]
pub async fn create_saved_token(
    db: &SqlitePool,
    host_id: &str,
    project: &str,
    instance: &str,
    port: u16,
    label: &str,
    now: i64,
    expires_at: Option<i64>,
) -> anyhow::Result<(RdpTokenSummary, String)> {
    let raw = generate_token("rdp_s_");
    let hash = sha256_hex(&raw);
    let target_uuid = generate_uuid_v4();

    let res = sqlx::query(
        "INSERT INTO rdp_tokens \
         (host_id, project, instance, port, label, target_uuid, token_hash, created_at, expires_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(host_id)
    .bind(project)
    .bind(instance)
    .bind(i64::from(port))
    .bind(label)
    .bind(&target_uuid)
    .bind(&hash)
    .bind(now)
    .bind(expires_at)
    .execute(db)
    .await?;

    let summary = RdpTokenSummary {
        id: res.last_insert_rowid(),
        label: label.to_owned(),
        port,
        target_uuid,
        created_at: now,
        expires_at,
        last_used_at: None,
    };
    Ok((summary, raw))
}

pub async fn delete_token(
    db: &SqlitePool,
    id: i64,
    host_id: &str,
    project: &str,
    instance: &str,
) -> anyhow::Result<bool> {
    let res = sqlx::query(
        "DELETE FROM rdp_tokens \
         WHERE id = ? AND host_id = ? AND project = ? AND instance = ?",
    )
    .bind(id)
    .bind(host_id)
    .bind(project)
    .bind(instance)
    .execute(db)
    .await?;
    Ok(res.rows_affected() > 0)
}

pub async fn delete_all<'e, E: SqliteExecutor<'e>>(exec: E) -> anyhow::Result<u64> {
    let res = sqlx::query("DELETE FROM rdp_tokens").execute(exec).await?;
    Ok(res.rows_affected())
}

pub fn generate_uuid_v4() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("OS RNG available");
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

fn generate_token(prefix: &str) -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("OS RNG available");
    format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes))
}

pub fn sha256_hex(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

/// Render a `.rdp` file pointing at the hub's RD Gateway (`public_origin` host)
/// with the UUID target and PAA `gatewayaccesstoken`.
pub fn render_rdp_file(
    gateway_host: &str,
    target_uuid: &str,
    port: u16,
    token: &str,
    username: Option<&str>,
) -> String {
    let mut lines = vec![
        format!("full address:s:{target_uuid}.incus:{port}"),
        format!("gatewayhostname:s:{gateway_host}"),
        "gatewayusagemethod:i:1".to_owned(),
        "gatewayprofileusagemethod:i:1".to_owned(),
        "gatewaycredentialmethod:i:1".to_owned(),
        "gatewaycredentialssource:i:5".to_owned(),
        format!("gatewayaccesstoken:s:{token}"),
        "prompt for credentials:i:1".to_owned(),
        "compression:i:1".to_owned(),
        "bitmapcachepersistenable:i:1".to_owned(),
        "connection type:i:7".to_owned(),
        "networkautodetect:i:1".to_owned(),
        "bandwidthautodetect:i:1".to_owned(),
        "dynamic resolution:i:1".to_owned(),
    ];
    if let Some(user) = username.map(str::trim).filter(|u| !u.is_empty()) {
        // Strip CR/LF to prevent injecting extra .rdp directives.
        let clean: String = user.chars().filter(|c| *c != '\r' && *c != '\n').collect();
        if !clean.is_empty() {
            lines.push(format!("username:s:{clean}"));
        }
    }
    lines.join("\r\n") + "\r\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuid_v4_has_valid_shape() {
        let u = generate_uuid_v4();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert!(matches!(&u[19..20], "8" | "9" | "a" | "b"));
    }

    #[test]
    fn rdp_file_strips_newlines_from_username() {
        let rdp = render_rdp_file(
            "incus.example.com",
            "11111111-2222-4333-8444-555555555555",
            3389,
            "rdp_q_abc",
            Some("alice\r\ngatewayhostname:s:evil.example"),
        );
        assert!(rdp.contains("gatewayhostname:s:incus.example.com\r\n"));
        assert!(!rdp.contains("\r\ngatewayhostname:s:evil.example"));
        assert!(rdp.contains("full address:s:11111111-2222-4333-8444-555555555555.incus:3389\r\n"));
        assert!(rdp.contains("gatewaycredentialssource:i:5\r\n"));
        assert!(rdp.contains("compression:i:1\r\n"));
        assert!(rdp.contains("bitmapcachepersistenable:i:1\r\n"));
        assert!(rdp.contains("connection type:i:7\r\n"));
        assert!(rdp.contains("networkautodetect:i:1\r\n"));
        assert!(rdp.contains("bandwidthautodetect:i:1\r\n"));
        assert!(rdp.contains("dynamic resolution:i:1\r\n"));
    }
}
