-- Edge schema v2: playback memory and tasks queued from the edge.

-- Where each item was left, for "resume where you left off".
CREATE TABLE playback (
    item_id       INTEGER PRIMARY KEY REFERENCES items (id) ON DELETE CASCADE,
    position_secs REAL    NOT NULL DEFAULT 0 CHECK (position_secs >= 0),
    duration_secs REAL    CHECK (duration_secs IS NULL OR duration_secs >= 0),
    finished      INTEGER NOT NULL DEFAULT 0 CHECK (finished IN (0, 1)),
    updated_at    INTEGER NOT NULL DEFAULT (unixepoch())
);

-- Things picked on the edge page for the hub to fetch. Written by the page,
-- delivered by the seeper whenever the hub is reachable, so picking works
-- offline too.
CREATE TABLE requests (
    id             INTEGER PRIMARY KEY,
    module         TEXT    NOT NULL,
    entry_id       TEXT    NOT NULL,              -- the module's ID for it
    title          TEXT    NOT NULL,
    kind           TEXT    NOT NULL DEFAULT 'file',
    grp            TEXT,                          -- series, channel, feed
    profile        TEXT,                          -- NULL: the module's default
    estimate_bytes INTEGER CHECK (estimate_bytes IS NULL OR estimate_bytes >= 0),
    state          TEXT    NOT NULL DEFAULT 'queued'
                   CHECK (state IN ('queued', 'sent', 'refused')),
    hub_task_id    INTEGER,
    hub_state      TEXT,                          -- the task's state on the hub
    error          TEXT,
    created_at     INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at     INTEGER NOT NULL DEFAULT (unixepoch())
);

CREATE INDEX requests_by_state ON requests (state, id);
CREATE INDEX requests_by_entry ON requests (module, entry_id);

-- Last answer to each browse, so the page can show it while offline.
CREATE TABLE browse_cache (
    module     TEXT    NOT NULL,
    query      TEXT    NOT NULL,                  -- '' for the default list
    entries    TEXT    NOT NULL,                  -- JSON array of entries
    fetched_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (module, query)
);
