-- Edge schema v5: which hub task produced each item, to match picks to
-- what arrived.
ALTER TABLE items ADD COLUMN hub_task_id INTEGER;
