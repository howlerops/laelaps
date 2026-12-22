-- M4-009b: a cloud workspace made with login_from that borrows its source's ChatGPT session (the
-- source's Codex sign-in) for Codex, oh-my-pi and Teumi (docs/ops/agents-in-workspaces.md).
-- 1: each start asks the source for the session's files (made without its real refresh token) and
-- the copy's refreshes go to the source's Workspace DO. 0: no borrowing. No token is ever in D1.
ALTER TABLE workspaces ADD COLUMN borrows_chatgpt INTEGER NOT NULL DEFAULT 0;
