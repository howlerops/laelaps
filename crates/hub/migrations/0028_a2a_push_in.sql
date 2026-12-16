-- M2-006: push webhooks from outside (`byo`) agents. When the hub asks an agent that does not
-- stream but pushes (its card's `capabilities.pushNotifications`), it sends a push config
-- whose URL is `/a2a/push/{id}` and whose token only the agent knows. One row per config:
--   agent_id, thread_id, task_id  the agent and the hub task the pushes go into;
--   remote_task_id                the agent's own task id, once known: pushes about another
--                                 task are dropped;
--   token_hash                    SHA-256 (hex) of the token; the token itself is never kept;
--   state_json                    the A2A reader's place (`A2aTurn`, serialized), so each push
--                                 is read where the last one left off;
--   ready                         0 until the ask that made the config has read the agent's
--                                 first answer; pushes wait for it (the Queue retries them);
--   revoked_at_ms                 set when the task ends: the token stops working.

CREATE TABLE a2a_push_configs (
  id              TEXT    PRIMARY KEY NOT NULL,
  org_id          TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  agent_id        TEXT    NOT NULL,
  thread_id       TEXT    NOT NULL,
  task_id         TEXT    NOT NULL UNIQUE,
  remote_task_id  TEXT,
  token_hash      TEXT    NOT NULL CHECK (length(token_hash) = 64),
  state_json      TEXT    NOT NULL CHECK (json_valid(state_json)),
  ready           INTEGER NOT NULL DEFAULT 0 CHECK (ready IN (0, 1)),
  pushes          INTEGER NOT NULL DEFAULT 0,
  created_at_ms   INTEGER NOT NULL,
  updated_at_ms   INTEGER NOT NULL,
  revoked_at_ms   INTEGER
);
CREATE INDEX a2a_push_configs_by_agent ON a2a_push_configs (agent_id, created_at_ms);
