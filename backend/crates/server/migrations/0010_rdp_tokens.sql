CREATE TABLE rdp_tokens (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    host_id TEXT NOT NULL REFERENCES hosts(id) ON DELETE CASCADE,
    project TEXT NOT NULL DEFAULT 'default',
    instance TEXT NOT NULL,
    port INTEGER NOT NULL DEFAULT 3389,
    label TEXT NOT NULL,
    target_uuid TEXT NOT NULL,
    token_hash TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    last_used_at INTEGER
);

CREATE INDEX rdp_tokens_instance_idx ON rdp_tokens(host_id, project, instance);
