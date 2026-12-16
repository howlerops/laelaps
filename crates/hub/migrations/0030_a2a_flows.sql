-- M5C-012: flows as A2A agents (PLAN §1 "Our agents & flows → the world").
--
-- `a2a_flows`: the flows an org publishes over A2A. Each is a flow file (`flow`, YAML, checked
-- by the Flow DO when it is published), the name in it (`flow_name`), the input a message's
-- text fills (`input`, or none when a message sends only data parts), defaults for the other
-- inputs (`inputs_json`) and the card's skills. Each gets an Agent Card at
-- `/a2a/flows/{id}/.well-known/agent-card.json`; a `SendMessage` there starts a run of it.
-- Its tasks are `a2a_tasks` rows whose `agent_id` is the flow's id and whose `thread_id` is the
-- run id (the A2A `contextId`).

CREATE TABLE a2a_flows (
  id                  TEXT    PRIMARY KEY NOT NULL,
  org_id              TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  name                TEXT    NOT NULL,
  description         TEXT    NOT NULL DEFAULT '',
  flow                TEXT    NOT NULL,
  flow_name           TEXT    NOT NULL,
  input               TEXT,
  inputs_json         TEXT    NOT NULL DEFAULT '{}' CHECK (json_valid(inputs_json)),
  skills_json         TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(skills_json)),
  created_by_user_id  TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms       INTEGER NOT NULL,
  updated_at_ms       INTEGER NOT NULL,
  UNIQUE (org_id, name)
);
