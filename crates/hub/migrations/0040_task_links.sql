-- M6-001: links a task's work produced, starting with the draft pull requests a sandbox runner
-- opens for a cloud workspace made from repos. The Thread DO records a row when it appends a
-- `Custom{name: "pr_opened"}` event (turn-event.md §4.8) whose repo is one of the workspace's
-- and whose url is `https://github.com/<repo>/pull/<number>`; a row already there is kept as it
-- is, so the event never notifies twice. `GET /v1/threads/{id}/links` lists a thread's rows.
CREATE TABLE task_links (
  org_id     TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  thread_id  TEXT    NOT NULL,
  task_id    TEXT,
  kind       TEXT    NOT NULL CHECK (kind IN ('pull_request')),
  url        TEXT    NOT NULL,
  repo       TEXT    NOT NULL,
  number     INTEGER NOT NULL CHECK (number > 0),
  created_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  PRIMARY KEY (org_id, thread_id, url)
);
CREATE INDEX task_links_by_task ON task_links(org_id, task_id);
