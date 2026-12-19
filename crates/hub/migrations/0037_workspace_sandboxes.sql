-- M4-002: a cloud workspace's sandbox. `instance` is its size, `egress` the JSON array of
-- hostnames it may reach (stored as given; none are added), and `run_state` where it stands in
-- admission: `queued` (waiting for room under the account limits, oldest `queued_at` first),
-- `running` (its sandbox counts against the limits) or `stopped`. NULL: a local workspace, or
-- one made before M4-002.
ALTER TABLE workspaces ADD COLUMN instance TEXT;
ALTER TABLE workspaces ADD COLUMN egress TEXT;
ALTER TABLE workspaces ADD COLUMN run_state TEXT CHECK (run_state IN ('queued', 'running', 'stopped'));
ALTER TABLE workspaces ADD COLUMN queued_at TEXT;
CREATE INDEX workspaces_by_run_state ON workspaces(run_state, queued_at);
