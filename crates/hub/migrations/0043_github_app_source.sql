-- M6-001b: GitHub App access for cloud workspaces. A credential binding's `source` may now be
-- `github_app`: the hub mints a GitHub App installation token for the binding's repo owner at
-- each start and wake (crates/hub/src/github/app.rs), so like the other sources it names where
-- the credential comes from and never holds it. SQLite cannot change a CHECK in place, so the
-- table of 0038 is rebuilt with the wider CHECK; nothing references it.

CREATE TABLE workspace_credentials_new (
  org_id             TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  workspace_id       TEXT    NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  id                 TEXT    NOT NULL,
  host               TEXT    NOT NULL,
  path_prefixes      TEXT    NOT NULL,
  header             TEXT    NOT NULL,
  format             TEXT    NOT NULL,
  source             TEXT    NOT NULL
                       CHECK (source LIKE 'org\_credential:_%' ESCAPE '\'
                              OR source LIKE 'secrets\_store:_%' ESCAPE '\'
                              OR source = 'github_app'),
  created_by_user_id TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms      INTEGER NOT NULL,
  updated_at_ms      INTEGER NOT NULL,
  PRIMARY KEY (workspace_id, id)
);

INSERT INTO workspace_credentials_new (org_id, workspace_id, id, host, path_prefixes, header,
                                       format, source, created_by_user_id, created_at_ms,
                                       updated_at_ms)
  SELECT org_id, workspace_id, id, host, path_prefixes, header, format, source,
         created_by_user_id, created_at_ms, updated_at_ms
  FROM workspace_credentials;

DROP TABLE workspace_credentials;
ALTER TABLE workspace_credentials_new RENAME TO workspace_credentials;
CREATE INDEX workspace_credentials_by_org ON workspace_credentials(org_id, workspace_id);
