-- IDEA-006: the thoughts of a talk (docs/specs/client-api.md §5.21).
--
-- A thought is a stretch of a talk, `start_byte` to `end_byte`, and `words` is that stretch copied by
-- the hub to the letter: the agent that picks thoughts says where they are, never what they say. No
-- two of a talk overlap (the INSERT sees to it), so splitting a talk twice makes nothing twice.
--
-- A person can delete one: its words go, and its place stays taken, so that it does not come back
-- with the next split. Clearing all of a talk's thoughts, to split it afresh, takes the rows away.
CREATE TABLE idea_thoughts (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  id            TEXT    NOT NULL UNIQUE,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  talk_id       TEXT    NOT NULL REFERENCES idea_talks(id),
  start_byte    INTEGER NOT NULL CHECK (start_byte >= 0),
  end_byte      INTEGER NOT NULL,
  words         TEXT    NOT NULL,
  user_id       TEXT    NOT NULL REFERENCES users(id),
  agent         TEXT    CHECK (agent IS NULL OR length(agent) BETWEEN 1 AND 128),
  created_at_ms INTEGER NOT NULL,
  deleted_by    TEXT    REFERENCES users(id),
  deleted_at_ms INTEGER,
  UNIQUE (talk_id, start_byte),
  CHECK (end_byte > start_byte),
  CHECK ((deleted_by IS NULL) = (deleted_at_ms IS NULL)),
  CHECK (deleted_at_ms IS NULL OR words = '')
);
CREATE INDEX idea_thoughts_by_idea ON idea_thoughts(idea_id);

CREATE TRIGGER idea_thoughts_only_wiped BEFORE UPDATE ON idea_thoughts
WHEN OLD.deleted_at_ms IS NOT NULL OR NEW.deleted_at_ms IS NULL
  OR NEW.seq IS NOT OLD.seq OR NEW.id IS NOT OLD.id OR NEW.idea_id IS NOT OLD.idea_id
  OR NEW.talk_id IS NOT OLD.talk_id OR NEW.start_byte IS NOT OLD.start_byte
  OR NEW.end_byte IS NOT OLD.end_byte OR NEW.user_id IS NOT OLD.user_id
  OR NEW.agent IS NOT OLD.agent OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a thought never changes; its words can only be deleted');
END;

-- A talk that is deleted, alone or with its idea, takes the copies of its words with it.
CREATE TRIGGER idea_talks_wiped_thoughts AFTER UPDATE OF deleted_at_ms ON idea_talks
WHEN NEW.deleted_at_ms IS NOT NULL
BEGIN
  DELETE FROM idea_thoughts WHERE talk_id = NEW.id;
END;
