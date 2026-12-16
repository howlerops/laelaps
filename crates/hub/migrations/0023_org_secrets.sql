-- M2-002: per-org service credentials, envelope-encrypted (docs/ops/secrets.md).
--
-- `ciphertext` is the value sealed with a per-row data key (AES-256-GCM, the row's org, name
-- and version as associated data); `wrapped_key` is that data key sealed with the master key
-- whose id is `key_id`. The master key is a Worker secret or a Secrets Store binding, never in
-- D1. A `model_key` row holds no value at all: `secret_ref` names the Secrets Store secret that
-- holds it. `hint` is the last four characters of a value of twelve or more, for the settings
-- screen; it is the only part of a value stored in the clear. `version` counts sets (a rotation
-- is a set of a new value).

CREATE TABLE org_secrets (
  org_id             TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  name               TEXT    NOT NULL,
  kind               TEXT    NOT NULL CHECK (kind IN ('github_token', 'agent_api_key',
                       'access_service_token', 'cloudflare_deploy_token', 'model_key')),
  version            INTEGER NOT NULL DEFAULT 1,
  key_id             TEXT,
  wrapped_key        TEXT,
  ciphertext         TEXT,
  secret_ref         TEXT,
  hint               TEXT    NOT NULL DEFAULT '',
  created_by_user_id TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms      INTEGER NOT NULL,
  updated_at_ms      INTEGER NOT NULL,
  last_tested_at_ms  INTEGER,
  last_test_ok       INTEGER,
  PRIMARY KEY (org_id, name),
  CHECK ((kind = 'model_key') = (secret_ref IS NOT NULL)),
  CHECK ((kind = 'model_key') = (ciphertext IS NULL))
);
CREATE INDEX org_secrets_by_key ON org_secrets(key_id);
