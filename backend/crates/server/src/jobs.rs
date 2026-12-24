//! Jobs: Incus async operations the hub follows for the app. In memory; a
//! finished job is kept for an hour on the hub clock.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use tokio::sync::broadcast::Sender;
use utoipa::ToSchema;

use crate::agents::enroll::random_b64;
use crate::app::AppState;
use crate::auth::session::unix;
use crate::clock::Clock;
use crate::error::{ApiError, ErrorResponse};
use crate::events::AppEvent;
use crate::keys::access::{Area, Level};
use crate::keys::extract::Caller;

/// How long a finished job stays readable.
pub const KEEP: Duration = Duration::from_secs(3600);

pub type JobId = String;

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
    #[serde(flatten)]
    pub status: JobStatus,
    #[serde(skip)]
    finished: Option<SystemTime>,
    #[serde(skip)]
    started_by: Option<i64>,
}

#[cfg(test)]
impl Job {
    pub(crate) fn dummy(kind: &str, host_id: &str) -> Self {
        Self {
            id: "j1".into(),
            kind: kind.into(),
            host_id: host_id.into(),
            status: JobStatus::Running,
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

/// A job, flat: `{id, kind, host_id, state}`, plus `message` when it failed.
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
}

impl Jobs {
    pub fn new(clock: Arc<dyn Clock>, changes: Sender<AppEvent>) -> Self {
        Self {
            clock,
            jobs: Mutex::default(),
            changes,
        }
    }

    /// Run `fut` in the background as a job. `Ok` is success, `Err(message)`
    /// failure; so is a panic.
    pub fn spawn<F>(self: &Arc<Self>, kind: &str, host_id: &str, fut: F) -> JobId
    where
        F: Future<Output = Result<(), String>> + Send + 'static,
    {
        let id = random_b64(16).expect("the system has random bytes");
        {
            let mut jobs = self.jobs.lock().unwrap();
            self.expire(&mut jobs);
            let job = Job {
                id: id.clone(),
                kind: kind.to_owned(),
                host_id: host_id.to_owned(),
                status: JobStatus::Running,
                finished: None,
                started_by: None,
            };
            // Sent with the lock held, so updates go out in the order they happen.
            let _ = self.changes.send(AppEvent::JobUpdated { job: job.clone() });
            jobs.insert(id.clone(), job);
        }
        let this = self.clone();
        let job_id = id.clone();
        let (kind, host_id) = (kind.to_owned(), host_id.to_owned());
        tokio::spawn(async move {
            let status = match tokio::spawn(fut).await {
                Ok(Ok(())) => JobStatus::Success,
                Ok(Err(message)) => JobStatus::Failure { message },
                Err(_) => JobStatus::Failure {
                    message: "the job crashed".to_owned(),
                },
            };
            if let JobStatus::Failure { message } = &status {
                // Incus's texts can have several lines.
                let message = message.replace('\r', "\\r").replace('\n', "\\n");
                tracing::warn!("job {kind} on host {host_id} failed: {message}");
            }
            let now = this.clock.now();
            if let Some(job) = this.jobs.lock().unwrap().get_mut(&job_id) {
                job.status = status;
                job.finished = Some(now);
                let _ = this.changes.send(AppEvent::JobUpdated { job: job.clone() });
            }
        });
        id
    }

    /// Record that API key `key` started job `id`, so it may follow that job
    /// even without `instances: read`.
    pub fn started_by(&self, id: &str, key: i64) {
        if let Some(job) = self.jobs.lock().unwrap().get_mut(id) {
            job.started_by = Some(key);
        }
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

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/jobs/{id}", get(show))
}

/// `GET /api/v1/jobs/{id}` → `{id, kind, host_id, state, message?}`.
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
    if !caller.sees(&job.host_id) {
        return Err(ApiError::JOB_NOT_FOUND);
    }
    let own = caller.key().is_some_and(|k| job.started_by == Some(k.id));
    if !own {
        let area = if job.kind == "host.reboot" {
            Area::Updates
        } else {
            Area::Instances
        };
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

    #[tokio::test]
    async fn failed_jobs_are_logged() {
        let sink = Sink::default();
        // The jobs run on this thread too.
        let _guard = tracing::subscriber::set_default(sink.subscriber());
        let changes = events::channel();
        let mut updates = changes.subscribe();
        let jobs = Arc::new(Jobs::new(Arc::new(SystemClock), changes));
        jobs.spawn("instance.update", "h1", async { Err("no\r\nluck".into()) });
        jobs.spawn("instance.action", "h2", async { Ok(()) });
        for _ in 0..4 {
            updates.recv().await.unwrap();
        }
        let log = sink.text();
        assert_eq!(log.lines().count(), 1, "{log}");
        for part in ["WARN", "instance.update", "h1", r"no\r\nluck"] {
            assert!(log.contains(part), "{log}");
        }
    }
}
