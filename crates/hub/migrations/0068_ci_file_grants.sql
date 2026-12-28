-- M1A-017f: a yes to one CI-file change where the repository's switch is off. It holds for one
-- workspace and one repository, for an hour: that workspace's next push to the repository gets
-- a token with the workflows permission, for that push alone. source says where the yes came
-- from ('card': the button on the task page); another source can be added later.
CREATE TABLE IF NOT EXISTS ci_file_grants (
    org_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    repo TEXT NOT NULL,
    source TEXT NOT NULL,
    granted_by TEXT NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, workspace_id, repo)
);
