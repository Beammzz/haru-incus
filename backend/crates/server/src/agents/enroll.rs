//! One-time enrollment tokens and `POST /enroll` on the agent listener.
//!
//! A token's secret is 32 random bytes (base64url); only its SHA-256 (hex) is
//! stored. Redeeming it pins the TLS client certificate the agent used for
//! that request on the host. Every refusal is the same `403`, whatever check
//! failed, and failures are rate limited per peer address.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use axum::Json;
use axum::body::{Body, to_bytes};
use axum::extract::{ConnectInfo, State};
use axum::{Extension, http::StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{SqliteConnection, SqlitePool};
use subtle::ConstantTimeEq;

use crate::agents::listener::{Limits, PeerCert, is_fingerprint};
use crate::app::AppState;
use crate::auth::limiter::ip_key;
use crate::auth::session::unix;
use crate::error::ApiError;

/// How long a new token can be redeemed, on the hub's clock.
pub const TOKEN_TTL: Duration = Duration::from_secs(3600);
/// Failed enrollments allowed per peer address (IPv6: per /64) per `FAIL_WINDOW`.
pub const FAIL_LIMIT: usize = 10;
pub const FAIL_WINDOW: Duration = Duration::from_secs(15 * 60);

/// `n` random bytes, base64url without padding.
pub fn random_b64(n: usize) -> anyhow::Result<String> {
    let mut bytes = vec![0u8; n];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("system randomness: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Hex SHA-256 of a secret, as stored in `enroll_tokens.secret_hash`.
pub fn secret_hash(secret: &str) -> String {
    hex::encode(Sha256::digest(secret.as_bytes()))
}

/// Store a new token for `host_id`, valid for `TOKEN_TTL` from `now`, and
/// return its secret. Takes a connection so callers can use a transaction.
pub async fn issue_token(
    conn: &mut SqliteConnection,
    host_id: &str,
    now: SystemTime,
) -> anyhow::Result<String> {
    let secret = random_b64(32)?;
    sqlx::query("INSERT INTO enroll_tokens (host_id, secret_hash, expires_at) VALUES (?, ?, ?)")
        .bind(host_id)
        .bind(secret_hash(&secret))
        .bind(unix(now + TOKEN_TTL))
        .execute(conn)
        .await?;
    Ok(secret)
}

/// Redeem a token: if `secret` matches an unused, unexpired token of
/// `host_id`, and the host has no pinned agent and no other host has
/// `fingerprint`, mark the token used and pin `fingerprint`, in one
/// transaction. Returns whether that happened. Each write is conditional, so
/// two racing requests cannot both succeed.
pub async fn redeem(
    pool: &SqlitePool,
    host_id: &str,
    secret: &str,
    fingerprint: &str,
    now: SystemTime,
) -> anyhow::Result<bool> {
    anyhow::ensure!(
        is_fingerprint(fingerprint),
        "bad fingerprint {fingerprint:?}"
    );
    let now = unix(now);
    let hash = secret_hash(secret);
    let candidates: Vec<(i64, String)> = sqlx::query_as(
        "SELECT rowid, secret_hash FROM enroll_tokens \
         WHERE host_id = ? AND used_at IS NULL AND expires_at > ?",
    )
    .bind(host_id)
    .bind(now)
    .fetch_all(pool)
    .await?;
    // Compare against every candidate, without stopping early.
    let mut matched = None;
    for (rowid, stored) in candidates {
        if bool::from(stored.as_bytes().ct_eq(hash.as_bytes())) {
            matched = Some(rowid);
        }
    }
    let Some(rowid) = matched else {
        return Ok(false);
    };

    // The first statement writes, so the transaction holds SQLite's write
    // lock from the start; dropping it without commit rolls back.
    let mut tx = pool.begin().await?;
    let used = sqlx::query(
        "UPDATE enroll_tokens SET used_at = ? \
         WHERE rowid = ? AND used_at IS NULL AND expires_at > ?",
    )
    .bind(now)
    .bind(rowid)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    if used.rows_affected() != 1 {
        return Ok(false);
    }
    let pinned = sqlx::query(
        "UPDATE hosts SET agent_fingerprint = ? \
         WHERE id = ? AND agent_fingerprint IS NULL \
         AND NOT EXISTS (SELECT 1 FROM hosts WHERE agent_fingerprint = ?)",
    )
    .bind(fingerprint)
    .bind(host_id)
    .bind(fingerprint)
    .execute(&mut *tx)
    .await?;
    if pinned.rows_affected() != 1 {
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnrollRequest {
    host_id: String,
    secret: String,
}

/// Largest `POST /enroll` body read (the real one is about 100 bytes).
const MAX_BODY: usize = 4096;

/// `POST /enroll {host_id, secret}` → `200 {host_id}`, pinning the peer's
/// client certificate. Over the limit: `429 rate_limited` before any work.
/// Anything else (malformed, too large or slow body, unknown host, wrong,
/// used or expired secret, host already pinned, certificate pinned
/// elsewhere) is the same `403 enroll_refused` and counts once.
pub async fn handler(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(PeerCert(fingerprint)): Extension<PeerCert>,
    Extension(limits): Extension<Limits>,
    body: Body,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let now = state.clock.now();
    let attempt = state
        .enroll_limiter
        .begin(peer.ip(), now)
        .ok_or(ApiError::RATE_LIMITED)?;
    let read = tokio::time::timeout(limits.enroll_body_timeout, to_bytes(body, MAX_BODY)).await;
    let Ok(Ok(bytes)) = read else {
        return Err(ApiError::ENROLL_REFUSED);
    };
    let Ok(req) = serde_json::from_slice::<EnrollRequest>(&bytes) else {
        return Err(ApiError::ENROLL_REFUSED);
    };
    if !redeem(&state.db, &req.host_id, &req.secret, &fingerprint, now).await? {
        return Err(ApiError::ENROLL_REFUSED);
    }
    state.enroll_limiter.succeeded(attempt);
    Ok((StatusCode::OK, Json(json!({ "host_id": req.host_id }))))
}

/// Failed enrollments per peer address, in a sliding window. An attempt counts
/// as a failure from `begin` until `succeeded`, so parallel guesses cannot
/// overshoot. Separate from the login limits.
#[derive(Debug, Default)]
pub struct EnrollLimiter {
    failures: Mutex<HashMap<IpAddr, VecDeque<SystemTime>>>,
}

/// An enrollment attempt, counted as a failure until `EnrollLimiter::succeeded`.
#[derive(Debug)]
#[must_use]
pub struct EnrollAttempt {
    key: IpAddr,
    at: SystemTime,
}

impl EnrollLimiter {
    /// Start an attempt from `ip`, or `None` if it is over `FAIL_LIMIT`.
    pub fn begin(&self, ip: IpAddr, now: SystemTime) -> Option<EnrollAttempt> {
        let key = ip_key(ip);
        let mut failures = self.failures.lock().unwrap();
        failures.retain(|_, times| {
            while times
                .front()
                .is_some_and(|t| now.duration_since(*t).is_ok_and(|a| a >= FAIL_WINDOW))
            {
                times.pop_front();
            }
            !times.is_empty()
        });
        let times = failures.entry(key).or_default();
        if times.len() >= FAIL_LIMIT {
            return None;
        }
        times.push_back(now);
        Some(EnrollAttempt { key, at: now })
    }

    /// The attempt succeeded: it no longer counts (earlier failures still do).
    pub fn succeeded(&self, attempt: EnrollAttempt) {
        let mut failures = self.failures.lock().unwrap();
        if let Some(times) = failures.get_mut(&attempt.key) {
            if let Some(i) = times.iter().rposition(|t| *t == attempt.at) {
                times.remove(i);
            }
            if times.is_empty() {
                failures.remove(&attempt.key);
            }
        }
    }
}
