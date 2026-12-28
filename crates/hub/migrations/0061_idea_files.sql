-- IDEA-010: the files of an idea: voice memos, PDFs, photos (docs/specs/client-api.md §5.21).
--
-- idea_files: one row per file; its bytes are in R2 (`BLOBS`) under the idea, not under the task or
-- message they came with, so deleting a task leaves them. A row is written before its bytes and is
-- shown once `uploaded_at_ms` is set; the hourly sweep takes away a row that never got them.
--
-- `purged_at_ms` says that a deleted file is gone for good: its name goes, and then the sweep removes
-- its bytes and sets `bytes_gone_at_ms`. In that order, so that no file is ever there without bytes.
CREATE TABLE idea_files (
  seq            INTEGER PRIMARY KEY AUTOINCREMENT,
  id             TEXT    NOT NULL UNIQUE,
  idea_id        TEXT    NOT NULL REFERENCES ideas(id),
  name           TEXT    NOT NULL,
  mime_type      TEXT    NOT NULL,
  size           INTEGER NOT NULL CHECK (size BETWEEN 1 AND 20971520),
  user_id        TEXT    NOT NULL REFERENCES users(id),
  created_at_ms  INTEGER NOT NULL,
  uploaded_at_ms INTEGER,
  deleted_by     TEXT    REFERENCES users(id),
  deleted_at_ms  INTEGER,
  purged_at_ms   INTEGER,
  bytes_gone_at_ms INTEGER,
  CHECK ((deleted_by IS NULL) = (deleted_at_ms IS NULL)),
  CHECK (purged_at_ms IS NULL OR (deleted_at_ms IS NOT NULL AND name = '')),
  CHECK (bytes_gone_at_ms IS NULL OR purged_at_ms IS NOT NULL)
);
CREATE INDEX idea_files_by_idea ON idea_files(idea_id, seq);
-- What the sweep looks for, and what counts as stored.
CREATE INDEX idea_files_kept ON idea_files(bytes_gone_at_ms, purged_at_ms, deleted_at_ms);

-- What a file is never changes, and a purged one never comes back.
CREATE TRIGGER idea_files_fixed BEFORE UPDATE ON idea_files
WHEN OLD.bytes_gone_at_ms IS NOT NULL
  OR (OLD.purged_at_ms IS NOT NULL
      AND (NEW.purged_at_ms IS NOT OLD.purged_at_ms OR NEW.deleted_at_ms IS NOT OLD.deleted_at_ms))
  OR NEW.seq IS NOT OLD.seq OR NEW.id IS NOT OLD.id OR NEW.idea_id IS NOT OLD.idea_id
  OR (NEW.name IS NOT OLD.name AND NEW.purged_at_ms IS NULL)
  OR NEW.mime_type IS NOT OLD.mime_type OR NEW.size IS NOT OLD.size
  OR NEW.user_id IS NOT OLD.user_id OR NEW.created_at_ms IS NOT OLD.created_at_ms
BEGIN
  SELECT RAISE(ABORT, 'a file of an idea never changes; it can only be deleted');
END;

-- Deleting an idea deletes its files in the same statement; the sweep then removes their bytes.
CREATE TRIGGER ideas_wiped_files AFTER UPDATE OF deleted_at_ms ON ideas WHEN NEW.deleted_at_ms IS NOT NULL
BEGIN
  UPDATE idea_files SET deleted_by = NEW.deleted_by, deleted_at_ms = NEW.deleted_at_ms
  WHERE idea_id = NEW.id AND deleted_at_ms IS NULL;
END;
