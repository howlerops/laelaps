-- IDEA-001: ideas, each a page of words with every version kept (docs/specs/client-api.md §5.21).
--
-- ideas: one row per idea. Its words are its newest numbered version; a row without a version (a
-- create that stopped half way) is never listed, and a retry with the same key finishes it. No
-- cascade from orgs or users, like audit_log: nothing takes an idea's words along with it.
CREATE TABLE ideas (
  id            TEXT    PRIMARY KEY NOT NULL,
  org_id        TEXT    NOT NULL REFERENCES orgs(id),
  created_by    TEXT    NOT NULL REFERENCES users(id),
  created_at_ms INTEGER NOT NULL
);
CREATE INDEX ideas_by_org ON ideas(org_id);

-- idea_versions: every wording anyone saved, append-only (the triggers below). `base` is the version
-- the person had open. A save becomes version base + 1 only while `base` is the newest; one that
-- comes second is kept with no number, so both wordings stay readable. The UNIQUE key is what
-- lets only one of two saves at once take the number. `seq` orders the lists and is their cursor.
CREATE TABLE idea_versions (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  id            TEXT    NOT NULL UNIQUE,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  number        INTEGER CHECK (number IS NULL OR number = base + 1),
  base          INTEGER NOT NULL CHECK (base >= 0),
  title         TEXT    NOT NULL,
  body          TEXT    NOT NULL,
  user_id       TEXT    NOT NULL REFERENCES users(id),
  created_at_ms INTEGER NOT NULL,
  UNIQUE (idea_id, number)
);
CREATE INDEX idea_versions_by_idea ON idea_versions(idea_id, seq);

CREATE TRIGGER idea_versions_no_update BEFORE UPDATE ON idea_versions
BEGIN
  SELECT RAISE(ABORT, 'idea_versions is append-only');
END;

CREATE TRIGGER idea_versions_no_delete BEFORE DELETE ON idea_versions
BEGIN
  SELECT RAISE(ABORT, 'idea_versions is append-only');
END;
