-- M4-014a: whether a task in this workspace could push to a repo not known to be private. Tasks
-- there ask before acting unless the hub lets no-questions runs reach public repos. Rows made
-- before this column count as such.
ALTER TABLE workspaces ADD COLUMN public_repos INTEGER NOT NULL DEFAULT 1;
