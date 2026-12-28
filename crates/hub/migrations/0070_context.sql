-- CTX-001: shared context, the decisions, plans and ideas people keep per project
-- (docs/specs/client-api.md §5.20). A project is a GitHub repo, `owner/name` in lower case.
--
-- context_entries: one row per entry. An agent's suggestion is `suggested` until a person keeps or
-- dismisses it; only a person's session makes an entry `kept`. `replaced` and `retired` entries
-- stay readable and leave the note new tasks start with. user_id is who kept it (NULL while it is
-- suggested) and agent the harness that suggested it. thread_id, task_id and message_id say where
-- it came from; the hub fills them in, never the agent. version goes up by one at every change.
CREATE TABLE context_entries (
  id            TEXT    PRIMARY KEY NOT NULL,
  org_id        TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  project       TEXT    NOT NULL CHECK (project = lower(project) AND project LIKE '_%/_%'),
  kind          TEXT    NOT NULL CHECK (kind IN ('decision', 'plan', 'idea')),
  state         TEXT    NOT NULL CHECK (state IN ('suggested', 'kept', 'dismissed', 'replaced', 'retired')),
  title         TEXT    NOT NULL,
  body          TEXT    NOT NULL DEFAULT '',
  user_id       TEXT    REFERENCES users(id) ON DELETE SET NULL,
  agent         TEXT,
  thread_id     TEXT,
  task_id       TEXT,
  message_id    TEXT,
  replaces      TEXT,
  replaced_by   TEXT,
  version       INTEGER NOT NULL DEFAULT 1,
  created_at_ms INTEGER NOT NULL,
  updated_at_ms INTEGER NOT NULL
);
CREATE INDEX context_entries_by_project ON context_entries(org_id, project, state, updated_at_ms);
CREATE INDEX context_entries_by_thread ON context_entries(org_id, thread_id);

-- context_notes: the exact note a thread's first message started with. projects is a JSON array of
-- the workspace's repos; entry_ids a JSON array of the entries the note numbers, in its order (a
-- suggestion names the one it would replace by that number).
CREATE TABLE context_notes (
  thread_id     TEXT    PRIMARY KEY NOT NULL,
  org_id        TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  projects      TEXT    NOT NULL,
  note          TEXT    NOT NULL,
  entry_ids     TEXT    NOT NULL,
  created_at_ms INTEGER NOT NULL
);
