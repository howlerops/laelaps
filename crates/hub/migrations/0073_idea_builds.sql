-- APP-001: building an idea (docs/specs/client-api.md §5.21). A press on Build is a numbered brief: one
-- version of the idea's page and one version of a sketch, neither of which ever changes, so what an
-- agent builds from stays the same while people go on with the idea.
--
-- A brief holds no copy of the words. Words that a person deletes for good are gone from it too.
-- `workspace_id`, `thread_id` and `repos` are set once, when the task that builds it starts; until then
-- pressing Build again finds the same brief.
CREATE TABLE idea_builds (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  number        INTEGER NOT NULL CHECK (number >= 1),
  version       INTEGER NOT NULL CHECK (version >= 1),
  sketch_id     TEXT    REFERENCES idea_sketches(id),
  sketch_number INTEGER,
  user_id       TEXT    NOT NULL REFERENCES users(id),
  created_at_ms INTEGER NOT NULL,
  repos         TEXT    CHECK (repos IS NULL OR json_valid(repos)),
  workspace_id  TEXT,
  thread_id     TEXT,
  UNIQUE (idea_id, number),
  CHECK ((sketch_id IS NULL) = (sketch_number IS NULL)),
  CHECK ((workspace_id IS NULL) = (thread_id IS NULL) AND (repos IS NULL) = (thread_id IS NULL))
);
CREATE INDEX idea_builds_by_thread ON idea_builds(thread_id) WHERE thread_id IS NOT NULL;

CREATE TRIGGER idea_builds_stay BEFORE UPDATE ON idea_builds
WHEN OLD.thread_id IS NOT NULL OR NEW.seq IS NOT OLD.seq OR NEW.idea_id IS NOT OLD.idea_id
  OR NEW.number IS NOT OLD.number OR NEW.version IS NOT OLD.version
  OR NEW.sketch_id IS NOT OLD.sketch_id OR NEW.sketch_number IS NOT OLD.sketch_number
  OR NEW.user_id IS NOT OLD.user_id OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a brief never changes; its task is set once');
END;

CREATE TRIGGER idea_builds_no_delete BEFORE DELETE ON idea_builds
BEGIN
  SELECT RAISE(ABORT, 'a brief keeps its row');
END;
