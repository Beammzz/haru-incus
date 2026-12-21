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

use crate::agents::enroll::random_b64;
use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::clock::Clock;
use crate::error::ApiError;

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

#[derive(Debug, Clone, Serialize)]
pub struct Job {
    pub id: JobId,
    /// What it does, for example `instance.action`.
    pub kind: String,
    pub host_id: String,
    #[serde(flatten)]
    pub status: JobStatus,
    #[serde(skip)]
    finished: Option<SystemTime>,
}

pub struct Jobs {
    clock: Arc<dyn Clock>,
    jobs: Mutex<HashMap<JobId, Job>>,
}

impl Jobs {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            jobs: Mutex::default(),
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
            jobs.insert(
                id.clone(),
                Job {
                    id: id.clone(),
                    kind: kind.to_owned(),
                    host_id: host_id.to_owned(),
                    status: JobStatus::Running,
                    finished: None,
                },
            );
        }
        let this = self.clone();
        let job_id = id.clone();
        tokio::spawn(async move {
            let status = match tokio::spawn(fut).await {
                Ok(Ok(())) => JobStatus::Success,
                Ok(Err(message)) => JobStatus::Failure { message },
                Err(_) => JobStatus::Failure {
                    message: "the job crashed".to_owned(),
                },
            };
            let now = this.clock.now();
            if let Some(job) = this.jobs.lock().unwrap().get_mut(&job_id) {
                job.status = status;
                job.finished = Some(now);
            }
        });
        id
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
async fn show(
    State(state): State<AppState>,
    _user: AuthUser,
    Path(id): Path<String>,
) -> Result<Json<Job>, ApiError> {
    state.jobs.get(&id).map(Json).ok_or(ApiError::JOB_NOT_FOUND)
}
