-- IDEA-017: files on an idea up to 500 MB, that arrive in pieces (docs/specs/client-api.md §5.21).
--
-- idea_uploads: one row per file that is still arriving. Its bytes come in order: `received` says how
-- many are there, and whoever sends goes on from it after a dropped connection. `size` is NULL while
-- nobody knows it yet: a recording that is still being made. The row's id is the id the file will have.
--
-- `state` goes from `open` to `closing` once all bytes are there; the row then becomes a file and goes.
-- `dropped` says that its bytes are to go, and the row after them. Neither goes back.
CREATE TABLE idea_uploads (
  id            TEXT    PRIMARY KEY NOT NULL,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  name          TEXT    NOT NULL,
  mime_type     TEXT    NOT NULL,
  size          INTEGER CHECK (size BETWEEN 1 AND 524288000),
  part_size     INTEGER NOT NULL CHECK (part_size > 0),
  received      INTEGER NOT NULL DEFAULT 0 CHECK (received BETWEEN 0 AND COALESCE(size, 524288000)),
  state         TEXT    NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'closing', 'dropped')),
  user_id       TEXT    NOT NULL REFERENCES users(id),
  created_at_ms INTEGER NOT NULL,
  -- When the last bytes came.
  heard_at_ms   INTEGER NOT NULL
);
CREATE INDEX idea_uploads_by_idea ON idea_uploads(idea_id);
CREATE INDEX idea_uploads_heard ON idea_uploads(heard_at_ms);

-- A file that came in pieces stays in them: `part_size` is how large each one is but the last. NULL: all
-- its bytes are one object, as before.
ALTER TABLE idea_files ADD COLUMN part_size INTEGER;

-- `size` allowed 20 MB. SQLite changes no CHECK of a column that is there, so another column takes its
-- place, with every file's size in it. No row is added, deleted or moved.
DROP TRIGGER idea_files_fixed;
ALTER TABLE idea_files ADD COLUMN whole INTEGER NOT NULL DEFAULT 1 CHECK (whole BETWEEN 1 AND 524288000);
UPDATE idea_files SET whole = size;
ALTER TABLE idea_files DROP COLUMN size;
ALTER TABLE idea_files RENAME COLUMN whole TO size;

-- As in 0061, with `part_size`.
CREATE TRIGGER idea_files_fixed BEFORE UPDATE ON idea_files
WHEN OLD.bytes_gone_at_ms IS NOT NULL
  OR (OLD.purged_at_ms IS NOT NULL
      AND (NEW.purged_at_ms IS NOT OLD.purged_at_ms OR NEW.deleted_at_ms IS NOT OLD.deleted_at_ms))
  OR NEW.seq IS NOT OLD.seq OR NEW.id IS NOT OLD.id OR NEW.idea_id IS NOT OLD.idea_id
  OR (NEW.name IS NOT OLD.name AND NEW.purged_at_ms IS NULL)
  OR NEW.mime_type IS NOT OLD.mime_type OR NEW.size IS NOT OLD.size
  OR NEW.part_size IS NOT OLD.part_size
  OR NEW.user_id IS NOT OLD.user_id OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a file of an idea never changes; it can only be deleted');
END;
