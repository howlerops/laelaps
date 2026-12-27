-- IDEA-026: the sketches of an idea (docs/specs/client-api.md §5.21): web pages an agent built to show
-- what the idea could look like.
--
-- idea_sketches: one row per sketch. `link` is the secret part of its address, NULL while the link is
-- off; a link that is turned on again is a new one, so an address that went astray never opens again.
-- `proof_key` is what the addresses of earlier versions are proved with: nobody is ever given it.
-- idea_sketch_versions: every wording of the page. Like an idea's versions, a row only ever loses its
-- page: a person deletes the sketch for good, and who did it and when stays.
CREATE TABLE idea_sketches (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  id            TEXT    NOT NULL UNIQUE,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  proof_key     TEXT    NOT NULL CHECK (length(proof_key) >= 32),
  created_at_ms INTEGER NOT NULL,
  link          TEXT    UNIQUE CHECK (link IS NULL OR length(link) >= 32),
  link_by       TEXT    REFERENCES users(id),
  link_at_ms    INTEGER,
  deleted_by    TEXT    REFERENCES users(id),
  deleted_at_ms INTEGER,
  CHECK ((link IS NULL) = (link_by IS NULL) AND (link IS NULL) = (link_at_ms IS NULL)),
  CHECK ((deleted_by IS NULL) = (deleted_at_ms IS NULL)),
  CHECK (deleted_at_ms IS NULL OR link IS NULL)
);
CREATE INDEX idea_sketches_by_idea ON idea_sketches(idea_id, seq);

-- `html` is the last column, and `bytes` is its size, so that listing the versions and adding up what
-- an idea holds never read the pages.
CREATE TABLE idea_sketch_versions (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  sketch_id     TEXT    NOT NULL REFERENCES idea_sketches(id),
  number        INTEGER NOT NULL CHECK (number >= 1),
  user_id       TEXT    NOT NULL REFERENCES users(id),
  agent         TEXT    CHECK (agent IS NULL OR length(agent) BETWEEN 1 AND 128),
  created_at_ms INTEGER NOT NULL,
  wiped         INTEGER NOT NULL DEFAULT 0 CHECK (wiped IN (0, 1)),
  bytes         INTEGER NOT NULL CHECK (bytes >= 0),
  title         TEXT    NOT NULL,
  html          TEXT    NOT NULL,
  UNIQUE (sketch_id, number),
  CHECK (wiped = 0 OR (title = '' AND html = '' AND bytes = 0))
);

CREATE TRIGGER idea_sketches_stay BEFORE UPDATE ON idea_sketches
WHEN OLD.deleted_at_ms IS NOT NULL OR NEW.seq IS NOT OLD.seq OR NEW.id IS NOT OLD.id
  OR NEW.idea_id IS NOT OLD.idea_id OR NEW.proof_key IS NOT OLD.proof_key
  OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a sketch never moves, and a deleted one stays deleted');
END;

CREATE TRIGGER idea_sketches_no_delete BEFORE DELETE ON idea_sketches
BEGIN
  SELECT RAISE(ABORT, 'a sketch keeps its row; its pages can be deleted');
END;

CREATE TRIGGER idea_sketch_versions_only_wiped BEFORE UPDATE ON idea_sketch_versions
WHEN OLD.wiped = 1 OR NEW.wiped = 0 OR NEW.seq IS NOT OLD.seq
  OR NEW.sketch_id IS NOT OLD.sketch_id OR NEW.number IS NOT OLD.number
  OR NEW.user_id IS NOT OLD.user_id OR NEW.agent IS NOT OLD.agent
  OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a version of a sketch never changes; its page can only be deleted');
END;

CREATE TRIGGER idea_sketch_versions_no_delete BEFORE DELETE ON idea_sketch_versions
BEGIN
  SELECT RAISE(ABORT, 'a version of a sketch keeps its row; its page can be deleted');
END;

-- Deleting a sketch takes its pages, and deleting an idea its sketches, in the same statement.
CREATE TRIGGER idea_sketches_wiped AFTER UPDATE OF deleted_at_ms ON idea_sketches
WHEN NEW.deleted_at_ms IS NOT NULL
BEGIN
  UPDATE idea_sketch_versions SET title = '', html = '', bytes = 0, wiped = 1
  WHERE sketch_id = NEW.id AND wiped = 0;
END;

CREATE TRIGGER ideas_wiped_sketches AFTER UPDATE OF deleted_at_ms ON ideas
WHEN NEW.deleted_at_ms IS NOT NULL
BEGIN
  UPDATE idea_sketches
  SET link = NULL, link_by = NULL, link_at_ms = NULL,
      deleted_by = NEW.deleted_by, deleted_at_ms = NEW.deleted_at_ms
  WHERE idea_id = NEW.id AND deleted_at_ms IS NULL;
END;
