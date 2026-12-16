-- M1A-005a: the A2A edge out. Our fleet agents answer A2A 1.0 clients (PLAN §1 "Our agents &
-- flows → the world").
--
-- `a2a_keys`: per-org API keys an A2A client sends as `Authorization: Bearer sma_…`. Only the
-- SHA-256 of a key is kept (hex); the key is shown once when an admin makes it. `prefix` is
-- the first characters, to tell keys apart in a list. A revoked key stays for the record.
--
-- `a2a_agents`: the fleet agents an org publishes: one harness on one machine in one workspace.
-- Each gets an Agent Card at `/a2a/agents/{id}/.well-known/agent-card.json`. Nothing is
-- reachable over A2A until an admin publishes it.
--
-- `a2a_tasks`: one row per A2A task: the Thread DO task it is (`task_id`), its thread (the A2A
-- `contextId`), the agent and key that made it, and the task before it in the same context
-- (`prev_task_id`, the `referenceTaskIds` of a follow-up). `GetTask` finds a task here, so a
-- key only sees its own org's tasks.

CREATE TABLE a2a_keys (
  id                  TEXT    PRIMARY KEY NOT NULL,
  org_id              TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  name                TEXT    NOT NULL,
  key_hash            TEXT    NOT NULL UNIQUE CHECK (length(key_hash) = 64),
  prefix              TEXT    NOT NULL,
  created_by_user_id  TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms       INTEGER NOT NULL,
  last_used_at_ms     INTEGER,
  revoked_at_ms       INTEGER,
  UNIQUE (org_id, name)
);

CREATE TABLE a2a_agents (
  id                  TEXT    PRIMARY KEY NOT NULL,
  org_id              TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  name                TEXT    NOT NULL,
  description         TEXT    NOT NULL DEFAULT '',
  machine_id          TEXT    NOT NULL REFERENCES machines(id) ON DELETE CASCADE,
  harness             TEXT    NOT NULL,
  workspace_json      TEXT    NOT NULL CHECK (json_valid(workspace_json)),
  permission_mode     TEXT,
  skills_json         TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(skills_json)),
  created_by_user_id  TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms       INTEGER NOT NULL,
  updated_at_ms       INTEGER NOT NULL,
  UNIQUE (org_id, name)
);

CREATE TABLE a2a_tasks (
  task_id             TEXT    PRIMARY KEY NOT NULL,
  org_id              TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  agent_id            TEXT    NOT NULL,
  thread_id           TEXT    NOT NULL,
  key_id              TEXT    NOT NULL,
  prev_task_id        TEXT,
  created_at_ms       INTEGER NOT NULL
);
CREATE INDEX a2a_tasks_by_thread ON a2a_tasks (thread_id, created_at_ms);
