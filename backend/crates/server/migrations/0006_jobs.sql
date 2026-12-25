-- The history behind the app's Tasks bar: the jobs people started, newest
-- 10,000. `host_name` is kept and there is no foreign key, as the history
-- outlives a removed host. Timestamps are unix seconds.

CREATE TABLE jobs (
    id          TEXT    PRIMARY KEY,
    kind        TEXT    NOT NULL,
    -- `start`, `stop` or `restart`, for `instance.action`.
    action      TEXT,
    host_id     TEXT    NOT NULL,
    host_name   TEXT    NOT NULL,
    -- The instance.
    target      TEXT,
    -- `running`, `success` or `failure`.
    state       TEXT    NOT NULL,
    message     TEXT,
    started_at  INTEGER NOT NULL,
    finished_at INTEGER
);

CREATE INDEX idx_jobs_started ON jobs (started_at DESC, id DESC);

-- Whether an API key started it: the Tasks bar shows only what people did.
ALTER TABLE host_update_runs ADD COLUMN by_key INTEGER NOT NULL DEFAULT 0;
ALTER TABLE update_rollouts ADD COLUMN by_key INTEGER NOT NULL DEFAULT 0;
