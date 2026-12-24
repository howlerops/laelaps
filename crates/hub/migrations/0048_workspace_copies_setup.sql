-- M4-008d: a cloud workspace made with login_from that also copies its source's settings files
-- (Claude Code's, git's, Codex's, oh-my-pi's and Teumi's, by the runner's allowlist; never a
-- credential) at each start (docs/ops/harness-login.md, "Copy my setup"). 1: each start asks the
-- source for them along with the login. 0: the login alone. No file or path is ever in D1.
ALTER TABLE workspaces ADD COLUMN copies_setup INTEGER NOT NULL DEFAULT 0;
