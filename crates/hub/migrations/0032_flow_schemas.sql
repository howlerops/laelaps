-- M5C-003b: an org's saved output schemas for flow agent steps (`output.schema: <name>`).
-- crates/hub/src/a2a/flow_steps.rs; routes GET/PUT/DELETE /v1/a2a/schemas[/{name}].
CREATE TABLE IF NOT EXISTS flow_schemas (
  org_id TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  name TEXT NOT NULL,
  schema_json TEXT NOT NULL,
  updated_at_ms INTEGER NOT NULL,
  PRIMARY KEY (org_id, name)
);
