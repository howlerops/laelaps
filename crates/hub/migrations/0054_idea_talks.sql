-- IDEA-002: the talks of an idea, pasted in as text (docs/specs/client-api.md §5.21).
--
-- idea_talks: what somebody said, as it was pasted. Its words never change, so whatever is taken
-- from a talk later can point into it. Like an idea's versions, a row only ever loses its words: a
-- person deletes them for good, and who did it and when stays.
CREATE TABLE idea_talks (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  id            TEXT    NOT NULL UNIQUE,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  title         TEXT    NOT NULL,
  body          TEXT    NOT NULL,
  user_id       TEXT    NOT NULL REFERENCES users(id),
  created_at_ms INTEGER NOT NULL,
  deleted_by    TEXT    REFERENCES users(id),
  deleted_at_ms INTEGER,
  CHECK ((deleted_by IS NULL) = (deleted_at_ms IS NULL)),
  CHECK (deleted_at_ms IS NULL OR (title = '' AND body = ''))
);
CREATE INDEX idea_talks_by_idea ON idea_talks(idea_id, seq);

CREATE TRIGGER idea_talks_only_wiped BEFORE UPDATE ON idea_talks
WHEN OLD.deleted_at_ms IS NOT NULL OR NEW.deleted_at_ms IS NULL
  OR NEW.seq IS NOT OLD.seq OR NEW.id IS NOT OLD.id OR NEW.idea_id IS NOT OLD.idea_id
  OR NEW.user_id IS NOT OLD.user_id OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a talk never changes; its words can only be deleted');
END;

CREATE TRIGGER idea_talks_no_delete BEFORE DELETE ON idea_talks
BEGIN
  SELECT RAISE(ABORT, 'a talk keeps its row; its words can be deleted');
END;

-- Deleting an idea takes the words of its talks along, in the same statement.
CREATE TRIGGER ideas_wiped_talks AFTER UPDATE OF deleted_at_ms ON ideas WHEN NEW.deleted_at_ms IS NOT NULL
BEGIN
  UPDATE idea_talks
  SET title = '', body = '', deleted_by = NEW.deleted_by, deleted_at_ms = NEW.deleted_at_ms
  WHERE idea_id = NEW.id AND deleted_at_ms IS NULL;
END;
