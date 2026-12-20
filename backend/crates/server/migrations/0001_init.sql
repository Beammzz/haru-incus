-- Timestamps are unix seconds. Foreign keys are enforced (see db::open).

CREATE TABLE users (
    id            INTEGER PRIMARY KEY,
    username      TEXT    NOT NULL UNIQUE,
    password_hash TEXT    NOT NULL,
    totp_secret   TEXT    NOT NULL,
    created_at    INTEGER NOT NULL
);

CREATE TABLE sessions (
    id          INTEGER PRIMARY KEY,
    user_id     INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    token_hash  TEXT    NOT NULL UNIQUE,
    created_at  INTEGER NOT NULL,
    last_seen   INTEGER NOT NULL,
    fresh_until INTEGER NOT NULL
);

CREATE TABLE hosts (
    id                TEXT PRIMARY KEY,
    name              TEXT    NOT NULL UNIQUE,
    agent_fingerprint TEXT,
    status_note       TEXT,
    created_at        INTEGER NOT NULL,
    last_hello        INTEGER
);

CREATE TABLE enroll_tokens (
    host_id     TEXT    NOT NULL REFERENCES hosts (id) ON DELETE CASCADE,
    secret_hash TEXT    NOT NULL,
    expires_at  INTEGER NOT NULL,
    used_at     INTEGER
);

CREATE TABLE registries (
    name TEXT PRIMARY KEY,
    url  TEXT NOT NULL
);

INSERT INTO registries (name, url) VALUES
    ('docker.io', 'https://docker.io'),
    ('ghcr.io', 'https://ghcr.io');
