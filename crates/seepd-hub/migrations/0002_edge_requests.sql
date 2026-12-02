-- Hub schema v2: tasks queued from edges.

-- What each edge `Submit` created, so a resent request (after a lost reply)
-- returns the same tasks instead of queueing them twice.
CREATE TABLE edge_requests (
    node_id    TEXT    NOT NULL,
    request_id INTEGER NOT NULL,
    task_ids   TEXT    NOT NULL,                  -- JSON array of task IDs
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (node_id, request_id)
);
