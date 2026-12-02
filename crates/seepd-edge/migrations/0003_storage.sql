-- Edge schema v3: download timing and storage clean-up.

-- When the first byte of an item was asked for, and when it finished.
ALTER TABLE items ADD COLUMN started_at INTEGER;
ALTER TABLE items ADD COLUMN completed_at INTEGER;
