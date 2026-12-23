-- Named copies of a cloud-init text. Stored readable, like the rest.
CREATE TABLE cloud_init_snippets (
    id         INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL UNIQUE,
    text       TEXT    NOT NULL,
    updated_at INTEGER NOT NULL
);
