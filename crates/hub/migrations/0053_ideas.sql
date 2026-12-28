-- IDEA-001: ideas, each a page of words with every version kept (docs/specs/client-api.md §5.21).
--
-- ideas: one row per idea. Its words are its newest numbered version that nobody deleted; a row
-- without a version (a create that stopped half way) is never listed, and a retry with the same key
-- finishes it. No cascade from orgs or users, like audit_log: nothing takes an idea's words along
-- with it. Setting `deleted_at_ms` deletes the idea and wipes every version (the last trigger).
CREATE TABLE ideas (
  id            TEXT    PRIMARY KEY NOT NULL,
  org_id        TEXT    NOT NULL REFERENCES orgs(id),
  created_by    TEXT    NOT NULL REFERENCES users(id),
  created_at_ms INTEGER NOT NULL,
  deleted_by    TEXT    REFERENCES users(id),
  deleted_at_ms INTEGER,
  CHECK ((deleted_by IS NULL) = (deleted_at_ms IS NULL))
);
CREATE INDEX ideas_by_org ON ideas(org_id);

-- idea_versions: every wording anyone saved. `base` is the version the person had open. A save takes
-- the next free number only while `base` is the newest that is left; one that comes second is kept
-- with no number, so both wordings stay readable. The UNIQUE key is what lets only one of two
-- saves at once take a number. `seq` orders the lists and is their cursor.
--
-- A row never changes and never goes, but for one thing: a person can delete its words for good.
-- That empties `title` and `body` and leaves who did it and when, and the number, which is not
-- given out again.
CREATE TABLE idea_versions (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  id            TEXT    NOT NULL UNIQUE,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  number        INTEGER CHECK (number IS NULL OR number > base),
  base          INTEGER NOT NULL CHECK (base >= 0),
  title         TEXT    NOT NULL,
  body          TEXT    NOT NULL,
  user_id       TEXT    NOT NULL REFERENCES users(id),
  created_at_ms INTEGER NOT NULL,
  deleted_by    TEXT    REFERENCES users(id),
  deleted_at_ms INTEGER,
  UNIQUE (idea_id, number),
  CHECK ((deleted_by IS NULL) = (deleted_at_ms IS NULL)),
  CHECK (deleted_at_ms IS NULL OR (title = '' AND body = ''))
);
CREATE INDEX idea_versions_by_idea ON idea_versions(idea_id, seq);

CREATE TRIGGER idea_versions_only_wiped BEFORE UPDATE ON idea_versions
WHEN OLD.deleted_at_ms IS NOT NULL OR NEW.deleted_at_ms IS NULL
  OR NEW.seq IS NOT OLD.seq OR NEW.id IS NOT OLD.id OR NEW.idea_id IS NOT OLD.idea_id
  OR NEW.number IS NOT OLD.number OR NEW.base IS NOT OLD.base
  OR NEW.user_id IS NOT OLD.user_id OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a version of an idea never changes; its words can only be deleted');
END;

CREATE TRIGGER idea_versions_no_delete BEFORE DELETE ON idea_versions
BEGIN
  SELECT RAISE(ABORT, 'a version of an idea keeps its row; its words can be deleted');
END;

-- One statement deletes an idea with all its words, so it never stops half way.
CREATE TRIGGER ideas_wiped AFTER UPDATE OF deleted_at_ms ON ideas WHEN NEW.deleted_at_ms IS NOT NULL
BEGIN
  UPDATE idea_versions
  SET title = '', body = '', deleted_by = NEW.deleted_by, deleted_at_ms = NEW.deleted_at_ms
  WHERE idea_id = NEW.id AND deleted_at_ms IS NULL;
END;
