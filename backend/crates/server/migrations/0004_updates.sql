-- Host NixOS update/rollback runs and sequential multi-host rollouts.
-- Timestamps are unix seconds. Logs are capped at 512 KiB tail by the hub.

CREATE TABLE update_rollouts (
    id            TEXT    PRIMARY KEY,
    scope         TEXT    NOT NULL,
    state         TEXT    NOT NULL,
    host_ids      TEXT    NOT NULL,
    current_index INTEGER NOT NULL,
    message       TEXT,
    started_at    INTEGER NOT NULL,
    finished_at   INTEGER
);

CREATE TABLE host_update_runs (
    id              TEXT    PRIMARY KEY,
    host_id         TEXT    NOT NULL REFERENCES hosts (id) ON DELETE CASCADE,
    rollout_id      TEXT    REFERENCES update_rollouts (id) ON DELETE SET NULL,
    kind            TEXT    NOT NULL,
    scope           TEXT,
    state           TEXT    NOT NULL,
    previous_system TEXT,
    target_system   TEXT,
    message         TEXT,
    started_at      INTEGER NOT NULL,
    finished_at     INTEGER,
    log             TEXT    NOT NULL DEFAULT '',
    -- Where the agent's own log file goes on after `log`, which may be cut.
    log_offset      INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_host_update_runs_host_started
    ON host_update_runs (host_id, started_at DESC, id DESC);
CREATE INDEX idx_host_update_runs_rollout
    ON host_update_runs (rollout_id);
