-- IDEA-035: Teumi answers about ideas from the cloud too (docs/specs/client-api.md §5.21).
--
-- One cloud workspace per person, for all their questions about ideas. It holds no repository, because
-- nothing there asks before it acts. Once that workspace is archived, or was never made, the next
-- question puts another in its place. `busy_until_ms`: one question is making or starting it, and
-- until then no other does; a request that was cut off leaves it behind. `since_ms`: the workspace was
-- made or started over then, and holds nothing of a conversation from before.
CREATE TABLE idea_clouds (
  org_id        TEXT NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  user_id       TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  workspace_id  TEXT,
  busy_until_ms INTEGER NOT NULL DEFAULT 0,
  since_ms      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (org_id, user_id)
);
