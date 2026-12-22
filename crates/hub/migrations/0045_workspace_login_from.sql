-- M4-008c: a cloud workspace made with a copy of its owner's Claude login (docs/ops/harness-login.md).
-- login_from is the id of the workspace the copy came from, in the same org and with the same
-- owner_user_id. NULL: no copy. The login itself is never in D1: the Workspace Worker moves its
-- token file between the two sandboxes. A workspace with login_from is its owner's alone (only
-- they may start threads on its sandbox machine), and every start copies the login again.
ALTER TABLE workspaces ADD COLUMN login_from TEXT;
