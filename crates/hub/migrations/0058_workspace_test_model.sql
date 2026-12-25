-- M7-014: a workspace whose Teumi task runs on Teumi's built-in test model, not a real one.
-- Set only at create, by an admin, and shown on the workspace and its tasks as a test.
ALTER TABLE workspaces ADD COLUMN test_model INTEGER NOT NULL DEFAULT 0;
