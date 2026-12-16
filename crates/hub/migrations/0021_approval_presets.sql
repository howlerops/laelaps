-- M3-011b: workspace approval presets (client-api.md §5.10).
--
-- A preset lets approvals in one workspace (a path, on one machine or on any) be allowed without
-- asking: those of one ACP tool kind, or one tool call title, or both. Made when someone answers
-- `allow_always` or by hand; the runner reads them for its auto-allow (M4-008). An absent machine,
-- kind or title is stored as '' so the UNIQUE key treats "any" as one value.

CREATE TABLE approval_presets (
  id                 TEXT    PRIMARY KEY NOT NULL,
  org_id             TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  workspace          TEXT    NOT NULL,
  machine_id         TEXT    NOT NULL DEFAULT '',
  tool_kind          TEXT    NOT NULL DEFAULT '',
  title              TEXT    NOT NULL DEFAULT '',
  decision           TEXT    NOT NULL DEFAULT 'allow' CHECK (decision IN ('allow')),
  created_by_user_id TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms      INTEGER NOT NULL,
  CHECK (tool_kind <> '' OR title <> ''),
  UNIQUE (org_id, workspace, machine_id, tool_kind, title)
);
CREATE INDEX approval_presets_by_workspace ON approval_presets(org_id, workspace);
