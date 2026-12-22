-- M4-004: credentials bound to a cloud workspace, injected by the Workspace DO's outbound
-- handler (workers/workspace/src/outbound.ts), never placed in the sandbox.
--
-- A binding says: for HTTPS requests from this workspace's sandbox to `host` whose path matches
-- one of `path_prefixes` (a JSON array, e.g. ["/repos/acme/app/*"]), set `header` to `format`
-- with the credential in it (`{}` as is, or `{basic:USER}`). `source` names the credential, never
-- holds it: `org_credential:<name>` is an org credential of M2-002 (org_secrets, sealed), and
-- `secrets_store:<name>` a Cloudflare Secrets Store secret the Workspace Worker reads through its
-- binding. The hub resolves every binding at each start and wake. `id` is the admin's own name
-- for the binding (`github`, `anthropic`), one per workspace.
CREATE TABLE workspace_credentials (
  org_id             TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  workspace_id       TEXT    NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  id                 TEXT    NOT NULL,
  host               TEXT    NOT NULL,
  path_prefixes      TEXT    NOT NULL,
  header             TEXT    NOT NULL,
  format             TEXT    NOT NULL,
  source             TEXT    NOT NULL
                       CHECK (source LIKE 'org\_credential:_%' ESCAPE '\'
                              OR source LIKE 'secrets\_store:_%' ESCAPE '\'),
  created_by_user_id TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms      INTEGER NOT NULL,
  updated_at_ms      INTEGER NOT NULL,
  PRIMARY KEY (workspace_id, id)
);
CREATE INDEX workspace_credentials_by_org ON workspace_credentials(org_id, workspace_id);
