-- M4-001: the workspace image versions an org can run (images/workspace, built and pushed by
-- .github/workflows/workspace-image.yml). A tag is registered once with its registry digest and
-- the R2 key of its SPDX SBOM, and never changes. At most one version per org is the default;
-- new workspaces get it, existing ones keep the version they were given until upgraded (a fork
-- into a new sandbox, M4-005).
CREATE TABLE image_versions (
  org_id      TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  tag         TEXT    NOT NULL,
  digest      TEXT    NOT NULL,
  sbom_r2_key TEXT    NOT NULL,
  created_at  TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  is_default  INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
  PRIMARY KEY (org_id, tag)
);

-- The image version a cloud workspace runs (NULL: not recorded yet, or a local workspace).
ALTER TABLE workspaces ADD COLUMN image_tag TEXT;
