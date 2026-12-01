-- Hub schema v1.

-- Work requested by edges or by recurring schedules.
CREATE TABLE tasks (
    id           INTEGER PRIMARY KEY,
    module       TEXT    NOT NULL,
    args         TEXT    NOT NULL DEFAULT '[]',   -- JSON array of strings
    profile      TEXT,
    priority     INTEGER NOT NULL DEFAULT 5 CHECK (priority BETWEEN 0 AND 9),
    budget_bytes INTEGER CHECK (budget_bytes IS NULL OR budget_bytes >= 0),
    state        TEXT    NOT NULL DEFAULT 'queued'
                 CHECK (state IN ('queued', 'fetching', 'transforming', 'ready', 'failed', 'cancelled')),
    error        TEXT,
    created_at   INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at   INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE INDEX tasks_by_state ON tasks (state, priority DESC, created_at);

-- Finished, deliverable things (an episode, an article, a search bundle).
CREATE TABLE items (
    id         INTEGER PRIMARY KEY,
    task_id    INTEGER NOT NULL REFERENCES tasks (id) ON DELETE CASCADE,
    title      TEXT    NOT NULL,
    kind       TEXT    NOT NULL,                  -- video, audio, article, bundle, file
    metadata   TEXT    NOT NULL DEFAULT '{}',     -- JSON object
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);

-- The BLAKE3 blobs that make up an item, in order.
CREATE TABLE item_blobs (
    item_id  INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    role     TEXT    NOT NULL,                    -- file, media, thumb, subtitle, ...
    name     TEXT    NOT NULL,                    -- file name on the edge
    hash     TEXT    NOT NULL,
    size     INTEGER NOT NULL CHECK (size >= 0),
    PRIMARY KEY (item_id, position)
);

-- Append-only log edges read with a cursor.
CREATE TABLE feed (
    cursor       INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id      INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
    published_at INTEGER NOT NULL DEFAULT (unixepoch())
);

-- Edges allowed to connect, by iroh node ID.
CREATE TABLE peers (
    node_id   TEXT    PRIMARY KEY,
    name      TEXT    NOT NULL,
    paired_at INTEGER NOT NULL DEFAULT (unixepoch())
);
