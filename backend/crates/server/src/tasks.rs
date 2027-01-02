//! Tasks: what people started, with its end, for the app's Tasks bar. Jobs are
//! kept in the table `jobs`; host updates and rollbacks have their own. What an
//! API key started is not among them.

use std::collections::HashMap;

use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use utoipa::{IntoParams, ToSchema};

use crate::app::AppState;
use crate::auth::extract::AuthUser;
use crate::error::{ApiError, ErrorResponse};
use crate::jobs::{Job, JobStatus};

/// How many jobs are kept.
pub const KEEP: i64 = 10_000;

const PAGE: usize = 50;
const PAGE_MAX: usize = 200;

/// The longest message kept, in bytes.
const MESSAGE_MAX: usize = 4096;

/// Of a job with no end that this hub doesn't know: it was cut off by a restart,
/// or its end could not be written.
const INTERRUPTED: &str = "How it ended is unknown: the hub restarted while it ran.";

/// Where a task is. `interrupted`: the hub stopped while it ran, and how it
/// ended is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Running,
    Success,
    Failure,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Task {
    /// The id of the job, or of the update run for `host.update` and
    /// `host.rollback`.
    pub id: String,
    /// The kind of the job, for example `instance.action`, or `host.update` or
    /// `host.rollback`.
    pub kind: String,
    /// `start`, `stop`, `restart`, `freeze` or `unfreeze` for `instance.action`; the scope for
    /// `host.update`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub action: Option<String>,
    pub host_id: String,
    /// The host's name when it started; the host may be gone.
    pub host_name: String,
    /// The instance.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub target: Option<String>,
    /// The instance's project; not there for `default`.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub project: Option<String>,
    pub state: TaskState,
    /// Why it failed, or what is known of its end.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub message: Option<String>,
    /// Unix seconds.
    pub started_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub finished_at: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct TaskPage {
    /// Newest first.
    pub tasks: Vec<Task>,
    /// The `before` of the next page; not there on the last one.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub next: Option<String>,
}

#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TasksQuery {
    /// The `next` of the page before.
    before: Option<String>,
    /// 1 to 200; 50 if not given.
    limit: Option<usize>,
}

/// Keep `job`, which has just started, and drop what is over [`KEEP`].
pub async fn started(db: &SqlitePool, job: &Job) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO jobs (id, kind, action, host_id, host_name, target, state, started_at, project) \
         VALUES (?1, ?2, ?3, ?4, COALESCE((SELECT name FROM hosts WHERE id = ?4), ''), ?5, \
                 'running', ?6, ?7)",
    )
    .bind(&job.id)
    .bind(&job.kind)
    .bind(&job.action)
    .bind(&job.host_id)
    .bind(&job.target)
    .bind(job.started_at)
    .bind(&job.project)
    .execute(db)
    .await?;
    // A new row always gets the highest rowid plus one.
    sqlx::query("DELETE FROM jobs WHERE rowid <= (SELECT MAX(rowid) FROM jobs) - ?")
        .bind(KEEP)
        .execute(db)
        .await?;
    Ok(())
}

/// Keep how `job` ended.
pub async fn ended(db: &SqlitePool, job: &Job) -> sqlx::Result<()> {
    let (state, message) = outcome(&job.status);
    sqlx::query("UPDATE jobs SET state = ?, message = ?, finished_at = ? WHERE id = ?")
        .bind(match state {
            TaskState::Success => "success",
            _ => "failure",
        })
        .bind(message)
        .bind(job.finished_at)
        .bind(&job.id)
        .execute(db)
        .await?;
    Ok(())
}

fn outcome(status: &JobStatus) -> (TaskState, Option<String>) {
    match status {
        JobStatus::Running => (TaskState::Running, None),
        JobStatus::Success => (TaskState::Success, None),
        JobStatus::Failure { message } => {
            let end = message.floor_char_boundary(MESSAGE_MAX);
            (TaskState::Failure, Some(message[..end].to_owned()))
        }
    }
}

type Row = (
    String,
    String,
    Option<String>,
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    i64,
    Option<i64>,
    Option<String>,
);

/// Jobs and host runs as one list. Its order is that of [`TaskPage::tasks`].
const LIST: &str = "SELECT * FROM ( \
        SELECT id, kind, action, host_id, host_name, target, state, message, \
               started_at, finished_at, project \
        FROM jobs \
        UNION ALL \
        SELECT r.id, 'host.' || r.kind, r.scope, r.host_id, h.name, NULL, \
               CASE r.state WHEN 'succeeded' THEN 'success' WHEN 'failed' THEN 'failure' \
                            ELSE 'running' END, \
               r.message, r.started_at, r.finished_at, NULL \
        FROM host_update_runs r JOIN hosts h ON h.id = r.host_id \
        WHERE r.by_key = 0) \
     WHERE (started_at, id) < (?, ?) \
     ORDER BY started_at DESC, id DESC LIMIT ?";

/// `<started_at>-<id>`.
fn cursor(task: &Task) -> String {
    format!("{}-{}", task.started_at, task.id)
}

fn parse_cursor(text: &str) -> Option<(i64, &str)> {
    let (started_at, id) = text.split_once('-')?;
    Some((started_at.parse().ok()?, id))
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/tasks", get(list))
}

/// `GET /api/v1/tasks?before=&limit=` → `{tasks, next?}`, newest first.
#[utoipa::path(
    get,
    path = "/api/v1/tasks",
    operation_id = "listTasks",
    summary = "List what people started: jobs, host updates and rollbacks",
    tag = "jobs",
    security(("bearer" = []), ("cookie" = [])),
    params(TasksQuery),
    responses(
        (status = 200, description = "Newest first", body = TaskPage),
        (status = 400, description = "Bad `before` or `limit`", body = ErrorResponse),
        (status = 401, description = "Not signed in", body = ErrorResponse),
    ),
)]
pub async fn list(
    State(state): State<AppState>,
    _user: AuthUser,
    query: Result<Query<TasksQuery>, QueryRejection>,
) -> Result<Json<TaskPage>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::BAD_QUERY)?;
    let limit = query.limit.unwrap_or(PAGE);
    if !(1..=PAGE_MAX).contains(&limit) {
        return Err(ApiError::BAD_QUERY);
    }
    let before = match &query.before {
        Some(text) => Some(parse_cursor(text).ok_or(ApiError::BAD_QUERY)?),
        None => None,
    };
    // The jobs first: one that starts in between is in neither, but its event
    // comes after this request.
    let mut live: HashMap<String, Job> = state
        .jobs
        .all()
        .into_iter()
        .filter(|job| !job.by_key)
        .map(|job| (job.id.clone(), job))
        .collect();
    let (started_at, id) = before.unwrap_or((i64::MAX, ""));
    let rows: Vec<Row> = sqlx::query_as(LIST)
        .bind(started_at)
        .bind(id)
        .bind(limit as i64 + 1)
        .fetch_all(&state.db)
        .await?;
    let full = rows.len() > limit;
    let mut tasks = Vec::with_capacity(rows.len());
    for row in rows {
        let job = live.remove(&row.0);
        // It may have started after the jobs were read.
        let job = job.or_else(|| state.jobs.get(&row.0));
        tasks.push(task(row, job.as_ref()));
    }
    if before.is_none() && !live.is_empty() {
        // Those whose row isn't there (yet). One on a later page is older than
        // all here, and so cut off again.
        let hosts: Vec<(String, String)> = sqlx::query_as("SELECT id, name FROM hosts")
            .fetch_all(&state.db)
            .await?;
        let hosts: HashMap<_, _> = hosts.into_iter().collect();
        tasks.extend(live.into_values().map(|job| {
            let (state, message) = outcome(&job.status);
            Task {
                host_name: hosts.get(&job.host_id).cloned().unwrap_or_default(),
                id: job.id,
                kind: job.kind,
                action: job.action,
                host_id: job.host_id,
                target: job.target,
                project: job.project,
                state,
                message,
                started_at: job.started_at,
                finished_at: job.finished_at,
            }
        }));
        tasks.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
    }
    let more = full || tasks.len() > limit;
    tasks.truncate(limit);
    let next = if more { tasks.last().map(cursor) } else { None };
    Ok(Json(TaskPage { tasks, next }))
}

/// A row as a task. If it has no end yet, its `job` says how it is, as a row is
/// written a little later. A job that is gone was cut off.
fn task(row: Row, job: Option<&Job>) -> Task {
    let (
        id,
        kind,
        action,
        host_id,
        host_name,
        target,
        state,
        message,
        started_at,
        finished_at,
        project,
    ) = row;
    // The rows of host runs are kept right by the update manager.
    let is_job = kind != "host.update" && kind != "host.rollback";
    let (state, message, finished_at) = match (state.as_str(), job) {
        ("success", _) => (TaskState::Success, message, finished_at),
        ("failure", _) => (TaskState::Failure, message, finished_at),
        (_, Some(job)) => {
            let (state, message) = outcome(&job.status);
            (state, message, job.finished_at)
        }
        (_, None) if is_job => (TaskState::Interrupted, Some(INTERRUPTED.to_owned()), None),
        (_, None) => (TaskState::Running, message, finished_at),
    };
    Task {
        id,
        kind,
        action,
        host_id,
        host_name,
        target,
        project,
        state,
        message,
        started_at,
        finished_at,
    }
}
