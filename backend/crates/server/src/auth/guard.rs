//! One session guard for every app socket: it is checked before the upgrade
//! ([`app_socket`], [`SessionGuard::new`]) and then ends the socket as soon as
//! its session is gone ([`guarded`]).

use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocketUpgrade, close_code};
use axum::http::{HeaderMap, header};
use futures_util::{Sink, SinkExt};
use sqlx::SqlitePool;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Instant, sleep_until, timeout};

use crate::app::AppState;
use crate::auth::{extract, session};
use crate::clock::Clock;
use crate::error::ApiError;

/// How often an open socket's session is checked in the database, for what no
/// logout announces: a deleted row or an expiry.
pub const CHECK_EVERY: Duration = Duration::from_secs(5);

/// Capacity of the channel of signed-out token hashes.
pub const CAPACITY: usize = 64;

/// How long the client gets to take the `session ended` Close.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// The session of one open socket. Its database checks are by token hash and
/// write nothing, so an open socket does not count as use of the session.
pub struct SessionGuard {
    token_hash: String,
    ended: Receiver<String>,
    db: SqlitePool,
    clock: Arc<dyn Clock>,
    every: Duration,
    next_check: Instant,
}

impl SessionGuard {
    /// Watch the session of this request. It listens for logouts from here on
    /// and its first check of the database is still to come, so make it before
    /// the upgrade completes: no logout can fall between the two.
    pub fn new(state: &AppState, headers: &HeaderMap) -> Result<Self, ApiError> {
        Ok(Self {
            token_hash: session::token_hash(extract::token(headers)?.0),
            ended: state.ended_sessions.subscribe(),
            db: state.db.clone(),
            clock: state.clock.clone(),
            every: state.session_check,
            next_check: Instant::now(),
        })
    }

    /// Returns once the session is gone: signed out, deleted or expired, or
    /// the database can't say. Cancel-safe.
    pub async fn ended(&mut self) {
        loop {
            // A logout is heard also while the database is slow to answer.
            tokio::select! {
                hash = self.ended.recv() => match hash {
                    Ok(hash) if hash == self.token_hash => return,
                    Ok(_) => {}
                    // Ours may be among the missed ones: ask now.
                    Err(RecvError::Lagged(_)) => self.next_check = Instant::now(),
                    Err(RecvError::Closed) => return,
                },
                live = async {
                    sleep_until(self.next_check).await;
                    session::is_live(&self.db, &self.token_hash, self.clock.now()).await
                } => {
                    match live {
                        Ok(true) => self.next_check = Instant::now() + self.every,
                        Ok(false) => return,
                        Err(e) => {
                            // The app reconnects and is authenticated again.
                            tracing::warn!("can't check a socket's session: {e:#}");
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// What every app socket asks of its request after `AuthUser`: a cookie
/// request needs an `Origin` (browsers always send one on a WebSocket, and
/// `AuthUser` has compared it), and it must be a WebSocket upgrade.
pub fn app_socket(
    headers: &HeaderMap,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<WebSocketUpgrade, ApiError> {
    let cookie_auth = !headers.contains_key(header::AUTHORIZATION);
    if cookie_auth && !headers.contains_key(header::ORIGIN) {
        return Err(ApiError::CSRF);
    }
    ws.map_err(|_| ApiError::NOT_WEBSOCKET)
}

/// Serve `socket` until `serve` returns or the session ends. Then `serve` is
/// dropped wherever it is, even stuck in a send, and the client is sent Close
/// `1008` `session ended` if it takes it within 5 s.
pub async fn guarded<S>(mut socket: S, mut guard: SessionGuard, serve: impl AsyncFnOnce(&mut S))
where
    S: Sink<Message> + Unpin,
{
    tokio::select! {
        biased;
        () = guard.ended() => {}
        () = serve(&mut socket) => return,
    }
    let close = CloseFrame {
        code: close_code::POLICY,
        reason: "session ended".into(),
    };
    let _ = timeout(CLOSE_TIMEOUT, socket.send(Message::Close(Some(close)))).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::identity::Identity;
    use crate::clock::SystemClock;
    use crate::config::Config;
    use crate::events::tests::Stuck;

    /// A state with one signed-in session, whose checks are `every` apart, and
    /// a guard for that session.
    async fn guard_every(every: Duration) -> (AppState, SessionGuard) {
        let path = std::env::temp_dir().join(format!(
            "incus-ui-guard-{}-{}.toml",
            std::process::id(),
            every.as_millis()
        ));
        std::fs::write(
            &path,
            "bind = \"127.0.0.1:0\"\nagent_bind = \"127.0.0.1:0\"\n\
             agent_urls = [\"https://192.0.2.10:8485\"]\n\
             public_origin = \"https://incus.example.com\"\ndata_dir = \"/nonexistent\"\n",
        )
        .unwrap();
        let config = Config::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut state = AppState::new(
            config,
            Arc::new(SystemClock),
            crate::db::open_in_memory().await.unwrap(),
            Identity::generate(&[]).unwrap(),
        );
        state.session_check = every;
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, totp_secret, created_at) \
             VALUES (1, 'alice', '', '', 0)",
        )
        .execute(&state.db)
        .await
        .unwrap();
        let token = session::create(&state.db, 1, state.clock.now())
            .await
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        let guard = SessionGuard::new(&state, &headers).unwrap();
        (state, guard)
    }

    async fn delete_sessions(state: &AppState) {
        sqlx::query("DELETE FROM sessions")
            .execute(&state.db)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_client_that_stopped_reading_is_cut() {
        let (state, mut guard) = guard_every(Duration::from_secs(60)).await;
        // The first check, on the real clock: the database has its own thread.
        assert!(
            timeout(Duration::from_millis(200), guard.ended())
                .await
                .is_err()
        );
        tokio::time::pause();
        let hash = guard.token_hash.clone();
        let socket = tokio::spawn(guarded(Stuck, guard, async |socket: &mut Stuck| {
            let _ = socket.send(Message::text("output")).await;
        }));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!socket.is_finished(), "ended with a live session");
        let signed_out = Instant::now();
        state.ended_sessions.send(hash).unwrap();
        timeout(CLOSE_TIMEOUT + Duration::from_secs(1), socket)
            .await
            .expect("still serving a client that does not read")
            .unwrap();
        // It tried to say why, and gave up.
        assert!(signed_out.elapsed() >= CLOSE_TIMEOUT);
    }

    #[tokio::test]
    async fn a_session_gone_before_the_first_check_ends_at_once() {
        let (state, mut guard) = guard_every(Duration::from_secs(61)).await;
        delete_sessions(&state).await;
        timeout(Duration::from_secs(2), guard.ended())
            .await
            .expect("not asked at once");
    }

    #[tokio::test]
    async fn missed_logouts_make_it_check_at_once() {
        let (state, mut guard) = guard_every(Duration::from_secs(62)).await;
        assert!(
            timeout(Duration::from_millis(200), guard.ended())
                .await
                .is_err()
        );
        delete_sessions(&state).await;
        for i in 0..=CAPACITY {
            state.ended_sessions.send(format!("other-{i}")).unwrap();
        }
        timeout(Duration::from_secs(2), guard.ended())
            .await
            .expect("not asked after lagging");
    }
}
