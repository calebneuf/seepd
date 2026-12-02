-- Edge schema v4: watched status to pass back to the hub.

-- Latest watched/unwatched change per item, until the hub has it. The hub
-- tells the item's source (Plex, Jellyfin, TubeArchivist) if set up to.
CREATE TABLE watch_sync (
    item_id    INTEGER PRIMARY KEY REFERENCES items (id) ON DELETE CASCADE,
    watched    INTEGER NOT NULL CHECK (watched IN (0, 1)),
    attempts   INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
);
