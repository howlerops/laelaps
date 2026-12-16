-- M1A-008: push notifications to A2A clients. A client with an A2A key names a webhook for one
-- of its tasks (CreateTaskPushNotificationConfig, or SendMessage's
-- configuration.taskPushNotificationConfig); each status change of the task is POSTed there by
-- the A2A Worker's Queue consumer. One row per (task, config):
--   org_id, agent_id, key_id   who made it: only that org's keys of that agent see it;
--   url                        https, checked by the SSRF guard when made (and before every
--                              delivery); allow_loopback is 1 only for configs made in dev runs;
--   token                      the client's own token, sent back in X-A2A-Notification-Token;
--   last_key                   the status last delivered (state@timestamp), so a retried
--                              delivery sends nothing twice;
--   failures, last_error       failed deliveries in a row; at 5 the config is disabled
--                              (disabled_at_ms) and stays visible in the task's metadata.

CREATE TABLE a2a_push_out (
  task_id         TEXT    NOT NULL,
  id              TEXT    NOT NULL,
  org_id          TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  agent_id        TEXT    NOT NULL,
  key_id          TEXT    NOT NULL,
  url             TEXT    NOT NULL,
  token           TEXT,
  allow_loopback  INTEGER NOT NULL DEFAULT 0 CHECK (allow_loopback IN (0, 1)),
  last_key        TEXT,
  failures        INTEGER NOT NULL DEFAULT 0,
  last_error      TEXT,
  created_at_ms   INTEGER NOT NULL,
  updated_at_ms   INTEGER NOT NULL,
  disabled_at_ms  INTEGER,
  PRIMARY KEY (task_id, id)
);
