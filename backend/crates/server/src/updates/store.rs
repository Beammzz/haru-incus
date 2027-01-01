//! SQLite persistence for host update runs and multi-host update rollouts.

use std::collections::HashMap;

use sqlx::SqlitePool;

use super::{
    RolloutState, RolloutSummary, UpdateRunDetail, UpdateRunKind, UpdateRunState, UpdateRunSummary,
    UpdateScope,
};

type RunSummaryRow = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    Option<i64>,
    bool,
);

type RunDetailRow = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    Option<i64>,
    bool,
    String,
);

type RolloutRow = (
    String,
    String,
    String,
    String,
    i64,
    Option<String>,
    i64,
    Option<i64>,
    bool,
);

/// Keep at most the last `max_bytes` bytes of `s`, aligned to a UTF-8 char boundary.
pub fn truncate_tail_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut start = s.len() - max_bytes;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

fn map_run_summary(row: RunSummaryRow) -> anyhow::Result<UpdateRunSummary> {
    let (
        id,
        host_id,
        rollout_id,
        kind,
        scope,
        state,
        previous_system,
        target_system,
        message,
        started_at,
        finished_at,
        by_key,
    ) = row;
    Ok(UpdateRunSummary {
        id,
        host_id,
        rollout_id,
        kind: UpdateRunKind::parse(&kind)?,
        scope: scope.as_deref().map(UpdateScope::parse).transpose()?,
        state: UpdateRunState::parse(&state)?,
        previous_system,
        target_system,
        message,
        started_at,
        finished_at,
        by_key,
    })
}

fn map_run_detail(row: RunDetailRow) -> anyhow::Result<UpdateRunDetail> {
    let (
        id,
        host_id,
        rollout_id,
        kind,
        scope,
        state,
        previous_system,
        target_system,
        message,
        started_at,
        finished_at,
        by_key,
        log,
    ) = row;
    Ok(UpdateRunDetail {
        id,
        host_id,
        rollout_id,
        kind: UpdateRunKind::parse(&kind)?,
        scope: scope.as_deref().map(UpdateScope::parse).transpose()?,
        state: UpdateRunState::parse(&state)?,
        previous_system,
        target_system,
        message,
        started_at,
        finished_at,
        by_key,
        log,
    })
}

fn map_rollout(row: RolloutRow) -> anyhow::Result<RolloutSummary> {
    let (id, scope, state, host_ids_json, current_index, message, started_at, finished_at, by_key) =
        row;
    let host_ids: Vec<String> = serde_json::from_str(&host_ids_json)?;
    Ok(RolloutSummary {
        id,
        scope: UpdateScope::parse(&scope)?,
        state: RolloutState::parse(&state)?,
        host_ids,
        current_index: usize::try_from(current_index.max(0)).unwrap_or(0),
        message,
        started_at,
        finished_at,
        by_key,
    })
}

/// How many ended runs are kept for a host, and how many ended rollouts. A log
/// can have half a megabyte.
const KEPT: i64 = 50;

/// Also forgets the host's oldest runs that have ended.
pub async fn insert_run(pool: &SqlitePool, run: &UpdateRunSummary) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT INTO host_update_runs \
         (id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, by_key, log) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, '')",
    )
    .bind(&run.id)
    .bind(&run.host_id)
    .bind(&run.rollout_id)
    .bind(run.kind.as_str())
    .bind(run.scope.map(UpdateScope::as_str))
    .bind(run.state.as_str())
    .bind(&run.previous_system)
    .bind(&run.target_system)
    .bind(&run.message)
    .bind(run.started_at)
    .bind(run.finished_at)
    .bind(run.by_key)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM host_update_runs WHERE rowid IN \
         (SELECT rowid FROM host_update_runs \
          WHERE host_id = ? AND state NOT IN ('running', 'verifying') \
          ORDER BY started_at DESC, rowid DESC LIMIT -1 OFFSET ?)",
    )
    .bind(&run.host_id)
    .bind(KEPT)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Forget a run that never started on its host.
pub async fn delete_run(pool: &SqlitePool, id: &str) -> anyhow::Result<()> {
    sqlx::query("DELETE FROM host_update_runs WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn get_run(pool: &SqlitePool, id: &str) -> anyhow::Result<Option<UpdateRunDetail>> {
    let row: Option<RunDetailRow> = sqlx::query_as(
        "SELECT id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, by_key, log \
         FROM host_update_runs WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(map_run_detail).transpose()
}

pub async fn active_run_for_host(
    pool: &SqlitePool,
    host_id: &str,
) -> anyhow::Result<Option<UpdateRunSummary>> {
    let row: Option<RunSummaryRow> = sqlx::query_as(
        "SELECT id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, by_key \
         FROM host_update_runs \
         WHERE host_id = ? AND state IN ('running', 'verifying') \
         ORDER BY started_at DESC, rowid DESC LIMIT 1",
    )
    .bind(host_id)
    .fetch_optional(pool)
    .await?;
    row.map(map_run_summary).transpose()
}

pub async fn any_active_run(pool: &SqlitePool) -> anyhow::Result<bool> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM host_update_runs WHERE state IN ('running', 'verifying')",
    )
    .fetch_one(pool)
    .await?;
    Ok(count > 0)
}

pub async fn list_active_runs(pool: &SqlitePool) -> anyhow::Result<Vec<UpdateRunSummary>> {
    let rows: Vec<RunSummaryRow> = sqlx::query_as(
        "SELECT id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, by_key \
         FROM host_update_runs \
         WHERE state IN ('running', 'verifying') \
         ORDER BY started_at ASC, rowid ASC",
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter().map(map_run_summary).collect()
}

pub async fn latest_runs_by_host(
    pool: &SqlitePool,
) -> anyhow::Result<(
    HashMap<String, UpdateRunSummary>,
    HashMap<String, UpdateRunSummary>,
)> {
    let rows: Vec<RunSummaryRow> = sqlx::query_as(
        "SELECT id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, by_key \
         FROM host_update_runs \
         ORDER BY started_at DESC, rowid DESC",
    )
    .fetch_all(pool)
    .await?;
    let mut active = HashMap::new();
    let mut latest = HashMap::new();
    for row in rows {
        let run = map_run_summary(row)?;
        if run.state.is_active() {
            active
                .entry(run.host_id.clone())
                .or_insert_with(|| run.clone());
        }
        latest.entry(run.host_id.clone()).or_insert(run);
    }
    Ok((active, latest))
}

pub async fn latest_run_for_rollout_host(
    pool: &SqlitePool,
    rollout_id: &str,
    host_id: &str,
) -> anyhow::Result<Option<UpdateRunSummary>> {
    let row: Option<RunSummaryRow> = sqlx::query_as(
        "SELECT id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, by_key \
         FROM host_update_runs \
         WHERE rollout_id = ? AND host_id = ? \
         ORDER BY started_at DESC, rowid DESC LIMIT 1",
    )
    .bind(rollout_id)
    .bind(host_id)
    .fetch_optional(pool)
    .await?;
    row.map(map_run_summary).transpose()
}

pub async fn update_run_progress(
    pool: &SqlitePool,
    id: &str,
    state: UpdateRunState,
    previous_system: Option<&str>,
    target_system: Option<&str>,
    message: Option<&str>,
    finished_at: Option<i64>,
) -> anyhow::Result<Option<UpdateRunSummary>> {
    sqlx::query(
        "UPDATE host_update_runs \
         SET state = ?, \
             previous_system = COALESCE(?, previous_system), \
             target_system = COALESCE(?, target_system), \
             message = ?, \
             finished_at = ? \
         WHERE id = ?",
    )
    .bind(state.as_str())
    .bind(previous_system)
    .bind(target_system)
    .bind(message)
    .bind(finished_at)
    .bind(id)
    .execute(pool)
    .await?;

    let row: Option<RunSummaryRow> = sqlx::query_as(
        "SELECT id, host_id, rollout_id, kind, scope, state, previous_system, target_system, message, started_at, finished_at, by_key \
         FROM host_update_runs WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(map_run_summary).transpose()
}

/// Where to go on reading the agent's log of a run: what the last stored
/// chunk came with. The stored text says nothing about it, as it may be cut.
pub async fn log_offset(pool: &SqlitePool, id: &str) -> anyhow::Result<u64> {
    let offset: Option<i64> =
        sqlx::query_scalar("SELECT log_offset FROM host_update_runs WHERE id = ?")
            .bind(id)
            .fetch_optional(pool)
            .await?;
    Ok(offset.and_then(|o| u64::try_from(o).ok()).unwrap_or(0))
}

/// Append `chunk` to a run's stored log, keeping only the last `max_bytes` bytes
/// cut on a valid UTF-8 char boundary, and store `next_offset` with it.
pub async fn append_log(
    pool: &SqlitePool,
    id: &str,
    chunk: &str,
    next_offset: u64,
    max_bytes: usize,
) -> anyhow::Result<()> {
    // A transaction that reads first and writes later fails at once, without
    // waiting, if another connection wrote in between.
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
    let existing: Option<String> =
        sqlx::query_scalar("SELECT log FROM host_update_runs WHERE id = ?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    let Some(mut log) = existing else {
        return Ok(());
    };
    log.push_str(chunk);
    let trimmed = truncate_tail_utf8(&log, max_bytes);
    sqlx::query("UPDATE host_update_runs SET log = ?, log_offset = ? WHERE id = ?")
        .bind(trimmed)
        .bind(i64::try_from(next_offset)?)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// Also forgets the oldest rollouts that have ended.
pub async fn insert_rollout(pool: &SqlitePool, rollout: &RolloutSummary) -> anyhow::Result<()> {
    let mut tx = pool.begin().await?;
    let host_ids = serde_json::to_string(&rollout.host_ids)?;
    sqlx::query(
        "INSERT INTO update_rollouts \
         (id, scope, state, host_ids, current_index, message, started_at, finished_at, by_key) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&rollout.id)
    .bind(rollout.scope.as_str())
    .bind(rollout.state.as_str())
    .bind(host_ids)
    .bind(i64::try_from(rollout.current_index).unwrap_or(0))
    .bind(&rollout.message)
    .bind(rollout.started_at)
    .bind(rollout.finished_at)
    .bind(rollout.by_key)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM update_rollouts WHERE rowid IN \
         (SELECT rowid FROM update_rollouts WHERE finished_at IS NOT NULL \
          ORDER BY started_at DESC, rowid DESC LIMIT -1 OFFSET ?)",
    )
    .bind(KEPT)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

pub async fn get_rollout(pool: &SqlitePool, id: &str) -> anyhow::Result<Option<RolloutSummary>> {
    let row: Option<RolloutRow> = sqlx::query_as(
        "SELECT id, scope, state, host_ids, current_index, message, started_at, finished_at, by_key \
         FROM update_rollouts WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.map(map_rollout).transpose()
}

pub async fn active_rollout(pool: &SqlitePool) -> anyhow::Result<Option<RolloutSummary>> {
    let row: Option<RolloutRow> = sqlx::query_as(
        "SELECT id, scope, state, host_ids, current_index, message, started_at, finished_at, by_key \
         FROM update_rollouts \
         WHERE state = 'running' \
         ORDER BY started_at DESC, rowid DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    row.map(map_rollout).transpose()
}

pub async fn last_rollout(pool: &SqlitePool) -> anyhow::Result<Option<RolloutSummary>> {
    let row: Option<RolloutRow> = sqlx::query_as(
        "SELECT id, scope, state, host_ids, current_index, message, started_at, finished_at, by_key \
         FROM update_rollouts \
         ORDER BY started_at DESC, rowid DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    row.map(map_rollout).transpose()
}

pub async fn update_rollout(
    pool: &SqlitePool,
    id: &str,
    state: RolloutState,
    current_index: usize,
    message: Option<&str>,
    finished_at: Option<i64>,
) -> anyhow::Result<Option<RolloutSummary>> {
    sqlx::query(
        "UPDATE update_rollouts \
         SET state = ?, current_index = ?, message = ?, finished_at = ? \
         WHERE id = ?",
    )
    .bind(state.as_str())
    .bind(i64::try_from(current_index).unwrap_or(0))
    .bind(message)
    .bind(finished_at)
    .bind(id)
    .execute(pool)
    .await?;
    get_rollout(pool, id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_tail_utf8_respects_char_boundaries() {
        let s = "abééé"; // 2 + 6 = 8 bytes
        assert_eq!(truncate_tail_utf8(s, 8), "abééé");
        // Cutting 5 bytes from the end lands inside the first 'é' (byte index 3).
        assert_eq!(truncate_tail_utf8(s, 5), "éé");
        assert_eq!(truncate_tail_utf8(s, 4), "éé");
        assert_eq!(truncate_tail_utf8(s, 1), "");
        assert_eq!(truncate_tail_utf8(s, 0), "");
    }
}
