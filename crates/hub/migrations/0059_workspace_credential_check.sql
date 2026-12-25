-- M4-014f: the credential check's off switch. 1 (the default) keeps the commit check in the
-- workspace and the push check in its outbound handler; 0 turns both off for that workspace.
-- The AGENTS.md and CLAUDE.md check (M4-014e) is not part of it and stays on.
ALTER TABLE workspaces ADD COLUMN credential_check INTEGER NOT NULL DEFAULT 1;
