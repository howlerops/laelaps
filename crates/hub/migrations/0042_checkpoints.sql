-- M1A-012: per-turn checkpoints of a cloud workspace. When a run settles, the sandbox runner
-- takes a shadow-git commit and asks the hub (`POST /v1/workspaces/{id}/checkpoints`, with its
-- machine credential) to back up /workspace; the hub calls the Workspace DO's `backup`, keeps
-- the handle here and deletes the backups of all but the last 20 unnamed checkpoints of the
-- workspace (named ones, made by an admin, are kept). `handle` is the DO's BackupHandle as JSON,
-- passed back to `restoreBackup` / `deleteBackup`; `commits` the JSON object of each work
-- tree's shadow commit, by directory. A restore (`POST .../checkpoints/{id}/restore`) sets
-- `restored_at`.
CREATE TABLE checkpoints (
  id           TEXT    PRIMARY KEY NOT NULL,
  org_id       TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  workspace_id TEXT    NOT NULL,
  thread_id    TEXT,
  task_id      TEXT,
  turn         INTEGER CHECK (turn IS NULL OR turn > 0),
  label        TEXT    NOT NULL,
  name         TEXT,
  handle       TEXT    NOT NULL,
  git_ref      TEXT,
  commits      TEXT,
  created_at   TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  restored_at  TEXT
);
CREATE INDEX checkpoints_by_workspace ON checkpoints(org_id, workspace_id, created_at);
