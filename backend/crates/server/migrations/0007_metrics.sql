-- The history behind the Dashboard's graphs. Shares are 0 to 1, network is in
-- bytes a second, timestamps are unix seconds. Null: not known at that time.

-- Every push of an agent (15 s), for 24 hours.
CREATE TABLE host_samples (
    host_id TEXT    NOT NULL REFERENCES hosts (id) ON DELETE CASCADE,
    at      INTEGER NOT NULL,
    cpu     REAL,
    memory  REAL,
    net_rx  REAL,
    net_tx  REAL,
    PRIMARY KEY (host_id, at)
) WITHOUT ROWID;

-- Averages and highest values of 5 minutes, for `metrics_settings.keep_days`.
-- `at` is the start of the 5 minutes; `net_max` is of both ways together.
-- `*_n` is how many samples an average is of.
CREATE TABLE host_samples_5m (
    host_id    TEXT    NOT NULL REFERENCES hosts (id) ON DELETE CASCADE,
    at         INTEGER NOT NULL,
    cpu        REAL,
    cpu_n      INTEGER NOT NULL,
    cpu_max    REAL,
    memory     REAL,
    memory_n   INTEGER NOT NULL,
    memory_max REAL,
    net_rx     REAL,
    net_tx     REAL,
    net_n      INTEGER NOT NULL,
    net_max    REAL,
    PRIMARY KEY (host_id, at)
) WITHOUT ROWID;

-- One row. `token_hash` is the SHA-256 of the token that opens `/metrics`.
CREATE TABLE metrics_settings (
    id         INTEGER PRIMARY KEY CHECK (id = 1),
    keep_days  INTEGER NOT NULL DEFAULT 30,
    export     INTEGER NOT NULL DEFAULT 0,
    token_hash TEXT
);

INSERT INTO metrics_settings (id) VALUES (1);
