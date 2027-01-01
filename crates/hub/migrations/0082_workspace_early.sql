-- M7-020: a cloud workspace started while its person still types the task (workspaces::early).
-- `early` is NULL for every ordinary workspace. 'wanted': started ahead of its task and shown
-- nowhere; the task's create takes it (back to NULL) when everything but the name and the words is
-- as it was made. 'going': nobody took it, and the sweep archives it with what it holds.
-- `early_at`: when it was last asked for (ms). `early_key`: what it was made from.
ALTER TABLE workspaces ADD COLUMN early TEXT CHECK (early IN ('wanted', 'going'));
ALTER TABLE workspaces ADD COLUMN early_at INTEGER;
ALTER TABLE workspaces ADD COLUMN early_key TEXT;
-- One at a time for each person.
CREATE UNIQUE INDEX workspaces_one_early ON workspaces(org_id, owner_user_id) WHERE early = 'wanted';
