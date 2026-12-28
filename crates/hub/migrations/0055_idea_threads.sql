-- IDEA-003: the tasks that are about an idea (docs/specs/client-api.md §5.21).
--
-- One row per task, written once by the hub when the task starts. It is all the say an agent has over
-- ideas: a task with a row reads and writes that idea, as the person who started it, and a task
-- without one has no idea tools at all. `told_version` is the version of the page the task was last
-- sent word for word, and `read_version` the one it last read to its end, or saved itself (NULL: none yet).
-- A long page is read in parts: `reading_version` and `reading_part` are how far it has come.
CREATE TABLE idea_threads (
  thread_id     TEXT    PRIMARY KEY NOT NULL,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  user_id       TEXT    NOT NULL REFERENCES users(id),
  told_version  INTEGER,
  read_version  INTEGER,
  reading_version INTEGER,
  reading_part  INTEGER,
  created_at_ms INTEGER NOT NULL
);
CREATE INDEX idea_threads_by_idea ON idea_threads(idea_id, user_id, created_at_ms);

CREATE TRIGGER idea_threads_stay BEFORE UPDATE ON idea_threads
WHEN NEW.thread_id IS NOT OLD.thread_id OR NEW.idea_id IS NOT OLD.idea_id
  OR NEW.user_id IS NOT OLD.user_id OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a task never moves to another idea or person');
END;
