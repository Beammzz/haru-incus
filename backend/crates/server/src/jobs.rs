//! Jobs: Incus async operations the hub follows for the app. In memory; a
//! finished job is kept for an hour on the hub clock. What people started is
//! also written down, see [`tasks`].

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use sqlx::SqlitePool;
use tokio::sync::broadcast::Sender;
use tokio::sync::watch;
use utoipa::ToSchema;

use crate::agents::enroll::random_b64;
use crate::app::AppState;
use crate::auth::session::unix;
use crate::clock::Clock;
use crate::error::{ApiError, ErrorResponse};
use crate::events::AppEvent;
use crate::keys::access::{Area, Level};
use crate::keys::extract::Caller;
use crate::projects::{DEFAULT, Project};
use crate::tasks;

/// How long a finished job stays readable.
pub const KEEP: Duration = Duration::from_secs(3600);

/// The least time between two updates of a job's progress.
const PROGRESS_EVERY: Duration = Duration::from_secs(1);

pub type JobId = String;

/// How far a running job is, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct Progress {
    pub done: u64,
    /// Absent if it isn't known.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub total: Option<u64>,
}

/// The job's end of [`Jobs::spawn_with_progress`].
pub struct ProgressTx(watch::Sender<Option<Progress>>);

impl ProgressTx {
    /// Say how far it is, as often as it likes: the app gets the newest once a
    /// second.
    pub fn send(&self, done: u64, total: Option<u64>) {
        self.0.send_replace(Some(Progress { done, total }));
    }
}

/// Serialised flat, tagged by `state`: `{"state":"running"}`,
/// `{"state":"success"}`, `{"state":"failure","message":"…"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Success,
    Failure { message: String },
}

/// Its OpenAPI schema is [`JobSchema`]: the flattened tagged enum would come out
/// as `allOf` over a `oneOf`, which client generators cannot turn into a class.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Job {
    pub id: JobId,
    /// What it does, for example `instance.action`.
    pub kind: String,
    pub host_id: String,
    /// `start`, `stop`, `restart`, `freeze` or `unfreeze`, for `instance.action`; the project it goes
    /// to, for `instance.move`; the pool, for `instance.pool`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The instance, project or other thing it is about.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The instance's project, if it isn't `default`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(flatten)]
    pub status: JobStatus,
    /// Unix seconds.
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<i64>,
    /// Whether an API key started it, and so no person.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub by_key: bool,
    /// Only while it runs, for a job that knows. Not in the history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    #[serde(skip)]
    finished: Option<SystemTime>,
    #[serde(skip)]
    started_by: Option<i64>,
}

/// A job to start, see [`Jobs::spawn`].
#[derive(Debug, Clone)]
pub struct NewJob {
    kind: String,
    host_id: String,
    action: Option<String>,
    target: Option<String>,
    project: Option<String>,
    key: Option<i64>,
}

impl NewJob {
    pub fn new(kind: &str, host_id: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            host_id: host_id.to_owned(),
            action: None,
            target: None,
            project: None,
            key: None,
        }
    }

    /// What an `instance.action` does, or where an `instance.move` goes.
    pub fn action(mut self, action: &str) -> Self {
        self.action = Some(action.to_owned());
        self
    }

    /// The instance it is about.
    pub fn target(mut self, name: &str) -> Self {
        self.target = Some(name.to_owned());
        self
    }

    /// The project of that instance.
    pub fn project(mut self, project: &Project) -> Self {
        self.project = project.told();
        self
    }

    /// Who starts it. An API key may follow its own job even without
    /// `instances: read`.
    pub fn by(self, caller: &Caller) -> Self {
        self.key(caller.key().map(|key| key.id))
    }

    /// The API key that starts it, if one does.
    pub fn key(mut self, id: Option<i64>) -> Self {
        self.key = id;
        self
    }
}

#[cfg(test)]
impl Job {
    pub(crate) fn dummy(kind: &str, host_id: &str) -> Self {
        Self {
            id: "j1".into(),
            kind: kind.into(),
            host_id: host_id.into(),
            action: None,
            target: None,
            project: None,
            status: JobStatus::Running,
            started_at: 0,
            finished_at: None,
            by_key: false,
            progress: None,
            finished: None,
            started_by: None,
        }
    }
}

/// Where a job is.
#[derive(ToSchema)]
#[schema(rename_all = "snake_case")]
#[allow(dead_code)] // describes `JobStatus`'s tag for the OpenAPI file only
enum JobState {
    Running,
    Success,
    Failure,
}

/// A job, flat: `{id, kind, host_id, state, started_at}`, plus `message` when
/// it failed.
#[derive(ToSchema)]
#[schema(as = Job)]
#[allow(dead_code)] // the OpenAPI shape of `Job`, which is serialised by hand
struct JobSchema {
    id: String,
    /// What it does, for example `instance.action`.
    kind: String,
    host_id: String,
    state: JobState,
    /// Why it failed; only with `state: failure`.
    #[schema(required = false, nullable = false)]
    message: Option<String>,
    /// `start`, `stop`, `restart`, `freeze` or `unfreeze`, for `instance.action`.
    #[schema(required = false, nullable = false)]
    action: Option<String>,
    /// The instance it is about.
    #[schema(required = false, nullable = false)]
    target: Option<String>,
    /// The instance's project; not there for `default`.
    #[schema(required = false, nullable = false)]
    project: Option<String>,
    /// Unix seconds.
    #[schema(required = false, nullable = false)]
    started_at: Option<i64>,
    #[schema(required = false, nullable = false)]
    finished_at: Option<i64>,
    /// `true` when an API key started it, and so no person.
    #[schema(required = false, nullable = false)]
    by_key: Option<bool>,
    /// How far it is; only with `state: running`, and not for every kind.
    #[schema(required = false, nullable = false)]
    progress: Option<Progress>,
}

impl utoipa::PartialSchema for Job {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        JobSchema::schema()
    }
}

impl ToSchema for Job {
    fn name() -> std::borrow::Cow<'static, str> {
        JobSchema::name()
    }

    fn schemas(
        schemas: &mut Vec<(
            String,
            utoipa::openapi::RefOr<utoipa::openapi::schema::Schema>,
        )>,
    ) {
        JobSchema::schemas(schemas);
    }
}

pub struct Jobs {
    clock: Arc<dyn Clock>,
    jobs: Mutex<HashMap<JobId, Job>>,
    /// Every status change goes out as `job.updated`.
    changes: Sender<AppEvent>,
    db: SqlitePool,
}

impl Jobs {
    pub fn new(clock: Arc<dyn Clock>, changes: Sender<AppEvent>, db: SqlitePool) -> Self {
        Self {
            clock,
            jobs: Mutex::default(),
            changes,
            db,
        }
    }

    /// Run `fut` in the background as a job. `Ok` is success, `Err(message)`
    /// failure; so is a panic. Neither waits for the database nor fails because
    /// of it.
    pub fn spawn<F>(self: &Arc<Self>, new: NewJob, fut: F) -> JobId
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        self.spawn_with_progress(new, |_| fut)
    }

    /// [`Jobs::spawn`] of a job that tells how far it is.
    pub fn spawn_with_progress<F>(
        self: &Arc<Self>,
        new: NewJob,
        f: impl FnOnce(ProgressTx) -> F,
    ) -> JobId
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        let (progress, said) = watch::channel(None);
        let fut = f(ProgressTx(progress));
        let id = random_b64(16).expect("the system has random bytes");
        let job = Job {
            id: id.clone(),
            kind: new.kind,
            host_id: new.host_id,
            action: new.action,
            target: new.target,
            project: new.project,
            status: JobStatus::Running,
            started_at: unix(self.clock.now()),
            finished_at: None,
            by_key: new.key.is_some(),
            progress: None,
            finished: None,
            started_by: new.key,
        };
        {
            let mut jobs = self.jobs.lock().unwrap();
            self.expire(&mut jobs);
            // Sent with the lock held, so updates go out in the order they happen.
            let _ = self.changes.send(AppEvent::JobUpdated { job: job.clone() });
            jobs.insert(id.clone(), job.clone());
        }
        let this = self.clone();
        tokio::spawn(async move {
            let written = (!job.by_key).then(|| {
                let (db, job) = (this.db.clone(), job.clone());
                tokio::spawn(async move { tasks::started(&db, &job).await })
            });
            let ended = tokio::select! {
                biased;
                ended = tokio::spawn(fut) => ended,
                ended = this.report(&job.id, said) => ended,
            };
            let status = match ended {
                Ok(Ok(())) => JobStatus::Success,
                Ok(Err(message)) => JobStatus::Failure { message },
                Err(_) => JobStatus::Failure {
                    message: "the job crashed".to_owned(),
                },
            };
            if let JobStatus::Failure { message } = &status {
                // Incus's texts can have several lines.
                let message = message.replace('\r', "\\r").replace('\n', "\\n");
                tracing::warn!("job {} on host {} failed: {message}", job.kind, job.host_id);
            }
            let now = this.clock.now();
            let job = Job {
                status,
                finished: Some(now),
                finished_at: Some(unix(now)),
                ..job
            };
            {
                let mut jobs = this.jobs.lock().unwrap();
                jobs.insert(job.id.clone(), job.clone());
                let _ = this.changes.send(AppEvent::JobUpdated { job: job.clone() });
            }
            // The start is written before the end.
            let Some(written) = written else { return };
            let result = match written.await {
                Ok(Ok(())) => tasks::ended(&this.db, &job).await,
                Ok(Err(e)) => Err(e),
                Err(_) => return,
            };
            if let Err(e) = result {
                tracing::warn!("job {} is missing in the history: {e}", job.id);
            }
        });
        id
    }

    /// Pass on the progress of a running job. Never ends by itself.
    async fn report<T>(&self, id: &str, mut said: watch::Receiver<Option<Progress>>) -> T {
        while said.changed().await.is_ok() {
            let progress = *said.borrow_and_update();
            if let Some(job) = self.jobs.lock().unwrap().get_mut(id) {
                job.progress = progress;
                let _ = self.changes.send(AppEvent::JobUpdated { job: job.clone() });
            }
            tokio::time::sleep(PROGRESS_EVERY).await;
        }
        std::future::pending().await
    }

    /// Every job that still runs or ended within the last hour.
    pub fn all(&self) -> Vec<Job> {
        let mut jobs = self.jobs.lock().unwrap();
        self.expire(&mut jobs);
        jobs.values().cloned().collect()
    }

    /// The job, or `None` if unknown or finished more than an hour ago.
    pub fn get(&self, id: &str) -> Option<Job> {
        let mut jobs = self.jobs.lock().unwrap();
        self.expire(&mut jobs);
        jobs.get(id).cloned()
    }

    fn expire(&self, jobs: &mut HashMap<JobId, Job>) {
        let now = self.clock.now();
        jobs.retain(|_, job| {
            job.finished
                .is_none_or(|done| now.duration_since(done).is_ok_and(|age| age < KEEP))
        });
    }
}

/// What an API key needs `read` of to hear of a job of this `kind`, unless it
/// started the job itself. `None`: only people may, as for every kind that
/// isn't listed here.
pub fn area(kind: &str) -> Option<Area> {
    match kind.split_once('.')? {
        ("instance" | "snapshot", _) => Some(Area::Instances),
        ("host", "reboot" | "shutdown" | "cleanup") => Some(Area::Updates),
        _ => None,
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/jobs/{id}", get(show))
}

/// `GET /api/v1/jobs/{id}` → `{id, kind, host_id, state, message?, …}`.
/// Unknown or expired: `404 not_found`.
#[utoipa::path(
    get,
    path = "/api/v1/jobs/{id}",
    operation_id = "getJob",
    summary = "Show a job",
    tag = "jobs",
    security(("bearer" = []), ("cookie" = [])),
    params(("id" = String, Path, description = "The `job_id` of an action")),
    responses(
        (status = 200, description = "The job", body = Job),
        (status = 401, description = "Not signed in", body = ErrorResponse),
        (status = 404, description = "Unknown, or finished more than an hour ago", body = ErrorResponse),
    ),
)]
async fn show(
    State(state): State<AppState>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<Json<Job>, ApiError> {
    let job = state.jobs.get(&id).ok_or(ApiError::JOB_NOT_FOUND)?;
    let project = job.project.as_deref().unwrap_or(DEFAULT);
    if !caller.sees_instance(&job.host_id, project) {
        return Err(ApiError::JOB_NOT_FOUND);
    }
    let own = caller.key().is_some_and(|k| job.started_by == Some(k.id));
    if !own && caller.key().is_some() {
        let area = area(&job.kind).ok_or(ApiError::KEY_FORBIDDEN)?;
        caller.require(area, Level::Read, unix(state.clock.now()))?;
    }
    Ok(Json(job))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;
    use crate::error::tests::Sink;
    use crate::events;

    #[test]
    fn a_kind_of_job_has_its_area_or_none() {
        for kind in [
            "instance.create",
            "instance.action",
            "instance.update",
            "instance.rollback",
            "instance.delete",
            "instance.rename",
            "instance.copy",
            "instance.pool",
            "instance.import",
            "instance.config",
            "snapshot.create",
            "snapshot.restore",
            "snapshot.delete",
        ] {
            assert_eq!(area(kind), Some(Area::Instances), "{kind}");
        }
        assert_eq!(area("host.reboot"), Some(Area::Updates));
        assert_eq!(area("host.shutdown"), Some(Area::Updates));
        assert_eq!(area("host.cleanup"), Some(Area::Updates));
        for kind in [
            "volume.create",
            "iso.upload",
            "bucket.delete",
            "s3.set",
            "network.update",
            "profile.update",
            "image.delete",
            "host.other",
            "something",
        ] {
            assert_eq!(area(kind), None, "{kind}");
        }
    }

    #[tokio::test]
    async fn failed_jobs_are_logged() {
        let sink = Sink::default();
        // The jobs run on this thread too.
        let _guard = tracing::subscriber::set_default(sink.subscriber());
        let changes = events::channel();
        let mut updates = changes.subscribe();
        let db = crate::db::open_in_memory().await.unwrap();
        let jobs = Arc::new(Jobs::new(Arc::new(SystemClock), changes, db));
        jobs.spawn(NewJob::new("instance.update", "h1"), async {
            Err("no\r\nluck".into())
        });
        jobs.spawn(NewJob::new("instance.action", "h2"), async { Ok(()) });
        for _ in 0..4 {
            updates.recv().await.unwrap();
        }
        let log = sink.text();
        assert_eq!(log.lines().count(), 1, "{log}");
        for part in ["WARN", "instance.update", "h1", r"no\r\nluck"] {
            assert!(log.contains(part), "{log}");
        }
    }

    /// Told often, passed on once a second, and gone at the end.
    #[tokio::test]
    async fn progress_is_the_newest_of_each_second() {
        let changes = events::channel();
        let mut updates = changes.subscribe();
        let db = crate::db::open_in_memory().await.unwrap();
        let jobs = Arc::new(Jobs::new(Arc::new(SystemClock), changes, db));
        let job = NewJob::new("iso.download", "h1");
        let id = jobs.spawn_with_progress(job, |progress| async move {
            for done in 0..=130 {
                progress.send(done, Some(200));
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok(())
        });
        let mut told = Vec::new();
        loop {
            let AppEvent::JobUpdated { job } = updates.recv().await.unwrap() else {
                continue;
            };
            if job.status != JobStatus::Running {
                assert_eq!(job.progress, None);
                break;
            }
            if let Some(progress) = job.progress {
                told.push((std::time::Instant::now(), progress.done));
            }
        }
        assert!(told.len() >= 2, "{told:?}");
        for pair in told.windows(2) {
            assert!(pair[1].0 - pair[0].0 > Duration::from_millis(900));
            assert!(pair[1].1 > pair[0].1, "{told:?}");
        }
        assert_eq!(jobs.get(&id).unwrap().progress, None);
    }
}
