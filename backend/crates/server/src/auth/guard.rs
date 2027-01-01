//! One session guard for every app socket: it is checked before the upgrade
//! ([`app_socket`], [`app_query`],
//! [`SessionGuard::new`]) and then ends the socket as soon as
//! its session is gone ([`guarded`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::extract::Query;
use axum::extract::rejection::QueryRejection;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocketUpgrade, close_code};
use axum::http::{HeaderMap, header};
use futures_util::{Sink, SinkExt};
use sqlx::SqlitePool;
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout};

use crate::app::AppState;
use crate::auth::extract;
use crate::auth::session::{self, Session, unix};
use crate::clock::Clock;
use crate::error::ApiError;
use crate::keys::access::{Area, KeyGrant, Level};
use crate::keys::store as key_store;

/// How often an open socket's session or API key is checked in the database,
/// for what no logout or key change announces: a deleted row or an expiry.
pub const CHECK_EVERY: Duration = Duration::from_secs(5);

/// Capacity of the channel of signed-out token hashes.
pub const CAPACITY: usize = 64;

/// How long the client gets to take the `session ended` / `access ended` Close.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Asks the database about one session. By token hash and without writing, so
/// it does not count as use of the session.
#[derive(Clone)]
pub struct SessionCheck {
    token_hash: String,
    db: SqlitePool,
    clock: Arc<dyn Clock>,
}

impl SessionCheck {
    /// The session as it is now, or `None` if it is gone or has expired. In a
    /// task of its own, so dropping this future (the socket closed) never cuts
    /// a query short: the pool would lose the connection.
    pub async fn peek(&self) -> anyhow::Result<Option<Session>> {
        let (db, hash) = (self.db.clone(), self.token_hash.clone());
        let now = self.clock.now();
        tokio::spawn(async move { session::peek(&db, &hash, now).await }).await?
    }
}

/// The session of one open socket.
pub struct SessionGuard {
    session: SessionCheck,
    ended: Receiver<String>,
    every: Duration,
    next_check: Instant,
}

impl SessionGuard {
    /// Watch the session of this request. It listens for logouts from here on
    /// and its first check of the database is still to come, so make it before
    /// the upgrade completes: no logout can fall between the two.
    pub fn new(state: &AppState, headers: &HeaderMap) -> Result<Self, ApiError> {
        Ok(Self {
            session: SessionCheck {
                token_hash: session::token_hash(extract::token(headers)?.0),
                db: state.db.clone(),
                clock: state.clock.clone(),
            },
            ended: state.ended_sessions.subscribe(),
            every: state.session_check,
            next_check: Instant::now(),
        })
    }

    /// For what must not start without a live session: `serve` in [`guarded`]
    /// runs beside the first check here, not after it.
    pub fn session(&self) -> SessionCheck {
        self.session.clone()
    }

    /// Returns once the session is gone: signed out, deleted or expired, or
    /// the database can't say. Cancel-safe.
    pub async fn ended(&mut self) {
        loop {
            // A logout is heard also while the database is slow to answer.
            tokio::select! {
                hash = self.ended.recv() => match hash {
                    Ok(hash) if hash == self.session.token_hash => return,
                    Ok(_) => {}
                    // Ours may be among the missed ones: ask now.
                    Err(RecvError::Lagged(_)) => self.next_check = Instant::now(),
                    Err(RecvError::Closed) => return,
                },
                live = async {
                    sleep_until(self.next_check).await;
                    self.session.peek().await
                } => {
                    // The app reconnects and is authenticated again.
                    match live {
                        Ok(Some(_)) => self.next_check = Instant::now() + self.every,
                        Ok(None) => return,
                        Err(e) => {
                            tracing::warn!("can't check a socket's session: {e:#}");
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// Asks the database about one API key, without writing. By the hash of its
/// secret, so a key that got a new one is gone for who came with the old one.
#[derive(Clone)]
pub struct KeyCheck {
    key_id: i64,
    token_hash: String,
    db: SqlitePool,
    clock: Arc<dyn Clock>,
}

impl KeyCheck {
    /// The key as it is now, or `None` if it was deleted or has a new secret.
    /// Runs in a task of its own so dropping this future never cuts a SQLite
    /// query short.
    pub async fn peek(&self) -> anyhow::Result<Option<KeyGrant>> {
        let (db, hash) = (self.db.clone(), self.token_hash.clone());
        tokio::spawn(async move { key_store::by_hash(&db, &hash).await }).await?
    }

    /// Current unix seconds on the hub's clock.
    pub fn now(&self) -> i64 {
        unix(self.clock.now())
    }
}

/// The API key of one open socket.
pub struct KeyGuard {
    check: KeyCheck,
    changes: Receiver<i64>,
    every: Duration,
    next_check: Instant,
    needs: Option<(Area, String)>,
    needs_host_shell: Arc<AtomicBool>,
    grant: watch::Sender<KeyGrant>,
}

impl KeyGuard {
    /// Watch the API key of this request. Subscribes to `key_changes` right
    /// away and schedules an immediate first DB check, so no change falls
    /// between authentication and the upgrade completing.
    pub fn new(
        state: &AppState,
        headers: &HeaderMap,
        grant: KeyGrant,
        needs: Option<(Area, String)>,
    ) -> Result<Self, ApiError> {
        let key_id = grant.id;
        let (tx, _) = watch::channel(grant);
        Ok(Self {
            check: KeyCheck {
                key_id,
                token_hash: session::token_hash(extract::token(headers)?.0),
                db: state.db.clone(),
                clock: state.clock.clone(),
            },
            changes: state.key_changes.subscribe(),
            every: state.session_check,
            next_check: Instant::now(),
            needs,
            needs_host_shell: Arc::new(AtomicBool::new(false)),
            grant: tx,
        })
    }

    /// Live view of the key's current grant, updated whenever a DB check sees
    /// a change.
    pub fn grant(&self) -> watch::Receiver<KeyGrant> {
        self.grant.subscribe()
    }

    /// Handle for one-off DB checks beside `serve` (e.g. right before opening
    /// a shell).
    pub fn check(&self) -> KeyCheck {
        self.check.clone()
    }

    /// Flag that `shells` sets when an instance shell is in a privileged
    /// container and therefore also requires `HostShell` to stay open.
    pub fn host_shell_flag(&self) -> Arc<AtomicBool> {
        self.needs_host_shell.clone()
    }

    fn satisfied(&self, grant: &KeyGrant, now: i64) -> bool {
        if !grant.live(now) {
            return false;
        }
        if let Some((area, host)) = &self.needs {
            if !grant.sees(host) || !grant.may(*area, Level::Write, now) {
                return false;
            }
            if self.needs_host_shell.load(Ordering::Acquire)
                && !grant.may(Area::HostShell, Level::Write, now)
            {
                return false;
            }
        }
        true
    }

    /// Returns once the key is gone, off, expired, failed to check, or no
    /// longer satisfies `needs`. Cancel-safe.
    pub async fn ended(&mut self) {
        loop {
            tokio::select! {
                id = self.changes.recv() => match id {
                    Ok(id) if id == self.check.key_id => self.next_check = Instant::now(),
                    Ok(_) => {}
                    // Ours may be among the missed ones: ask now.
                    Err(RecvError::Lagged(_)) => self.next_check = Instant::now(),
                    Err(RecvError::Closed) => return,
                },
                grant = async {
                    sleep_until(self.next_check).await;
                    self.check.peek().await
                } => {
                    match grant {
                        Ok(Some(grant)) => {
                            let now = self.check.now();
                            if !self.satisfied(&grant, now) {
                                return;
                            }
                            self.grant.send_if_modified(|current| {
                                if *current != grant {
                                    *current = grant;
                                    true
                                } else {
                                    false
                                }
                            });
                            self.next_check = Instant::now() + self.every;
                        }
                        Ok(None) => return,
                        Err(e) => {
                            tracing::warn!("can't check a socket's API key: {e:#}");
                            return;
                        }
                    }
                }
            }
        }
    }
}

/// Either a person's session guard or an API key guard for an open socket.
pub enum Guard {
    Session(SessionGuard),
    Key(KeyGuard),
}

impl Guard {
    pub async fn ended(&mut self) {
        match self {
            Self::Session(guard) => guard.ended().await,
            Self::Key(guard) => guard.ended().await,
        }
    }

    fn reason(&self) -> &'static str {
        match self {
            Self::Session(_) => "session ended",
            Self::Key(_) => "access ended",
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

/// The query of an app socket. The route takes it as a `Result` and calls this
/// after [`app_socket`], so a bad query does not hide a bad `Origin` and is
/// refused with the usual error body.
pub fn app_query<T>(query: Result<Query<T>, QueryRejection>) -> Result<T, ApiError> {
    query
        .map(|Query(query)| query)
        .map_err(|_| ApiError::BAD_QUERY)
}

/// Serve `socket` until `serve` returns or the session/key access ends. Then
/// `serve` is dropped wherever it is, even stuck in a send, and the client is
/// sent Close `1008` (`session ended` or `access ended`) if it takes it within
/// 5 s.
pub async fn guarded<S>(mut socket: S, mut guard: Guard, serve: impl AsyncFnOnce(&mut S))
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
        reason: guard.reason().into(),
    };
    let _ = timeout(CLOSE_TIMEOUT, socket.send(Message::Close(Some(close)))).await;
}

#[cfg(test)]
pub(crate) mod tests {
    use std::future::{Future, poll_fn};
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Poll;

    use super::*;
    use crate::agents::identity::Identity;
    use crate::clock::SystemClock;
    use crate::config::Config;
    use crate::events::tests::Stuck;

    impl SessionCheck {
        pub(crate) fn with_clock(self, clock: impl Clock + 'static) -> Self {
            let clock = Arc::new(clock);
            Self { clock, ..self }
        }
    }

    /// A state with one signed-in session, whose checks are `every` apart, and
    /// a guard for that session.
    pub(crate) async fn guard_every(every: Duration) -> (AppState, SessionGuard) {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "incus-ui-guard-{}-{}.toml",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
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

    #[tokio::test]
    async fn a_broadcast_alone_ends_it() {
        let (state, mut guard) = guard_every(Duration::from_secs(60)).await;
        // Past the first check; the row stays, so no check can end it.
        assert!(
            timeout(Duration::from_millis(200), guard.ended())
                .await
                .is_err()
        );
        state
            .ended_sessions
            .send(guard.session.token_hash.clone())
            .unwrap();
        timeout(Duration::from_secs(2), guard.ended())
            .await
            .expect("the logout was not heard");
    }

    /// A socket that closes drops `ended` wherever it is, also in the middle
    /// of a check. That must not cost the pool its connection (the in-memory
    /// database of the tests goes with it).
    #[tokio::test]
    async fn dropping_it_mid_check_leaves_the_database_alone() {
        let (_state, mut guard) = guard_every(Duration::from_secs(60)).await;
        for round in 0..40 {
            guard.next_check = Instant::now();
            {
                let mut ended = pin!(guard.ended());
                for _ in 0..=round % 8 {
                    let done = poll_fn(|cx| Poll::Ready(ended.as_mut().poll(cx).is_ready())).await;
                    assert!(!done, "ended with a live session (round {round})");
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
            let live = guard.session.peek().await;
            assert!(
                live.expect("the database is gone").is_some(),
                "round {round}"
            );
        }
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
        let hash = guard.session.token_hash.clone();
        let socket = tokio::spawn(guarded(
            Stuck,
            Guard::Session(guard),
            async |socket: &mut Stuck| {
                let _ = socket.send(Message::text("output")).await;
            },
        ));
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
        let (state, mut guard) = guard_every(Duration::from_secs(60)).await;
        delete_sessions(&state).await;
        timeout(Duration::from_secs(2), guard.ended())
            .await
            .expect("not asked at once");
    }

    #[tokio::test]
    async fn missed_logouts_make_it_check_at_once() {
        let (state, mut guard) = guard_every(Duration::from_secs(60)).await;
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
