-- M2-015b: org backups of the Thread DO event logs (docs/ops/dr.md).
--
-- One row per backup. The bytes are in R2 (`BACKUPS` binding) under `dr/{org_id}/{id}/`: one
-- `threads/{thread_id}.jsonl` per exported thread and a `manifest.json` that lists them. A
-- backup covers the org's threads in `thread_id` order, a page per call; `next_after` is the
-- last thread written, and `status` turns `complete` once a page reaches the end.

CREATE TABLE backups (
  id                 TEXT    PRIMARY KEY NOT NULL,
  org_id             TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  created_by_user_id TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms      INTEGER NOT NULL,
  updated_at_ms      INTEGER NOT NULL,
  status             TEXT    NOT NULL DEFAULT 'running' CHECK (status IN ('running', 'complete')),
  next_after         TEXT    NOT NULL DEFAULT '',
  thread_count       INTEGER NOT NULL DEFAULT 0,
  skipped_count      INTEGER NOT NULL DEFAULT 0,
  bytes              INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX backups_by_org ON backups(org_id, created_at_ms);
