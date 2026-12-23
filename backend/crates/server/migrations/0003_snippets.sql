-- Named copies of a cloud-init text. Stored readable, like the rest.
CREATE TABLE cloud_init_snippets (
    -- AUTOINCREMENT: a stale page must not reach a newer snippet.
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT    NOT NULL UNIQUE,
    text       TEXT    NOT NULL,
    updated_at INTEGER NOT NULL
);
