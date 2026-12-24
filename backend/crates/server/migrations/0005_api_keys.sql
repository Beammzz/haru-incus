-- API keys for scripts and agents, their host scopes, and their activity log.
-- Timestamps are unix seconds. Foreign keys are enforced (see db::open).

CREATE TABLE api_keys (
    -- AUTOINCREMENT: a stale page or deleted key id must not reach a newer key.
    id               INTEGER PRIMARY KEY AUTOINCREMENT,
    name             TEXT    NOT NULL UNIQUE,
    token_hash       TEXT    NOT NULL UNIQUE,
    enabled          INTEGER NOT NULL DEFAULT 1,
    all_hosts        INTEGER NOT NULL DEFAULT 0,
    permissions      TEXT    NOT NULL,
    host_shell_until INTEGER,
    created_at       INTEGER NOT NULL,
    expires_at       INTEGER NOT NULL,
    last_used        INTEGER,
    last_ip          TEXT
);

CREATE TABLE api_key_hosts (
    key_id  INTEGER NOT NULL REFERENCES api_keys (id) ON DELETE CASCADE,
    host_id TEXT    NOT NULL REFERENCES hosts (id)    ON DELETE CASCADE,
    PRIMARY KEY (key_id, host_id)
);

CREATE TABLE api_key_activity (
    id       INTEGER PRIMARY KEY AUTOINCREMENT,
    key_id   INTEGER NOT NULL REFERENCES api_keys (id) ON DELETE CASCADE,
    first_at INTEGER NOT NULL,
    last_at  INTEGER NOT NULL,
    count    INTEGER NOT NULL,
    method   TEXT    NOT NULL,
    path     TEXT    NOT NULL,
    status   INTEGER NOT NULL,
    area     TEXT,
    ip       TEXT
);

CREATE INDEX idx_api_key_activity_key_last
    ON api_key_activity (key_id, last_at DESC, id DESC);
