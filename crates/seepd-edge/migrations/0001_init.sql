-- Edge schema v1.

-- Small key/value state, e.g. the hub feed cursor.
CREATE TABLE sync_state (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

-- Items announced by the hub, whether or not their bytes have arrived.
CREATE TABLE items (
    id             INTEGER PRIMARY KEY,
    hub_item_id    INTEGER NOT NULL UNIQUE,
    title          TEXT    NOT NULL,
    kind           TEXT    NOT NULL,
    metadata       TEXT    NOT NULL DEFAULT '{}',
    priority       INTEGER NOT NULL DEFAULT 5 CHECK (priority BETWEEN 0 AND 9),
    state          TEXT    NOT NULL DEFAULT 'pending'
                   CHECK (state IN ('pending', 'seeping', 'complete', 'evicted')),
    pinned         INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1)),
    last_played_at INTEGER,
    created_at     INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE INDEX items_seep_order ON items (state, priority DESC, created_at);

-- Blobs per item and how much of each has been verified locally.
CREATE TABLE item_blobs (
    item_id    INTEGER NOT NULL REFERENCES items (id) ON DELETE CASCADE,
    position   INTEGER NOT NULL,
    role       TEXT    NOT NULL,
    name       TEXT    NOT NULL,
    hash       TEXT    NOT NULL,
    size       INTEGER NOT NULL CHECK (size >= 0),
    have_bytes INTEGER NOT NULL DEFAULT 0 CHECK (have_bytes BETWEEN 0 AND size),
    PRIMARY KEY (item_id, position)
);
