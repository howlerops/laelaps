-- M2-012c: where the hourly retention sweep is in `thread_hosts` (thread_id order). One row; the
-- sweep reads up to a page of threads after `after_thread_id`, prunes each through its Thread DO
-- and stores the last id, or '' once it reached the end (the next run starts over).
--
-- The retention periods themselves are the per-org columns `orgs.event_retention_days` and
-- `orgs.terminal_retention_days` (0002, defaults 90 and 30), set with PUT /v1/retention.

CREATE TABLE retention_sweep (
  id               INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
  after_thread_id  TEXT    NOT NULL DEFAULT '',
  updated_at_ms    INTEGER NOT NULL DEFAULT 0
);
INSERT INTO retention_sweep (id) VALUES (1);
