-- IDEA-011: a deleted idea, or a deleted file of one, can be brought back for a time
-- (docs/specs/client-api.md §5.21).
--
-- Until now `deleted_at_ms` on an idea wiped its words in the same statement. Now it only hides the
-- idea, and clearing it brings everything back. `purged_at_ms` is what wipes: the hourly sweep sets it
-- once the time is up, or a person who does not want to wait does. It is never taken back.
ALTER TABLE ideas ADD COLUMN purged_at_ms INTEGER;

DROP TRIGGER ideas_wiped;
DROP TRIGGER ideas_wiped_talks;
DROP TRIGGER ideas_wiped_files;
DROP TRIGGER ideas_wiped_sketches;

-- The ideas deleted before this lost their words then.
UPDATE ideas SET purged_at_ms = deleted_at_ms WHERE deleted_at_ms IS NOT NULL;

CREATE INDEX ideas_deleted ON ideas(purged_at_ms, deleted_at_ms) WHERE deleted_at_ms IS NOT NULL;

CREATE TRIGGER ideas_purge_is_for_good BEFORE UPDATE ON ideas
WHEN (OLD.purged_at_ms IS NOT NULL
      AND (NEW.purged_at_ms IS NOT OLD.purged_at_ms OR NEW.deleted_at_ms IS NOT OLD.deleted_at_ms))
  OR (NEW.purged_at_ms IS NOT NULL AND NEW.deleted_at_ms IS NULL)
BEGIN
  SELECT RAISE(ABORT, 'an idea whose words are gone cannot come back');
END;

-- One statement takes every word of an idea, so it never stops half way. Its files follow: the sweep
-- removes their bytes (crates/hub/src/ideas/files.rs).
CREATE TRIGGER ideas_purged AFTER UPDATE OF purged_at_ms ON ideas
WHEN OLD.purged_at_ms IS NULL AND NEW.purged_at_ms IS NOT NULL
BEGIN
  UPDATE idea_versions
  SET title = '', body = '', deleted_by = NEW.deleted_by, deleted_at_ms = NEW.deleted_at_ms
  WHERE idea_id = NEW.id AND deleted_at_ms IS NULL;
  UPDATE idea_talks
  SET title = '', body = '', deleted_by = NEW.deleted_by, deleted_at_ms = NEW.deleted_at_ms
  WHERE idea_id = NEW.id AND deleted_at_ms IS NULL;
  UPDATE idea_sketches
  SET link = NULL, link_by = NULL, link_at_ms = NULL,
      deleted_by = NEW.deleted_by, deleted_at_ms = NEW.deleted_at_ms
  WHERE idea_id = NEW.id AND deleted_at_ms IS NULL;
END;

-- A sketch's address stops with the idea, and does not start again by itself when the idea comes back:
-- a person turns it on again, at a new address.
CREATE TRIGGER ideas_deleted_links AFTER UPDATE OF deleted_at_ms ON ideas
WHEN NEW.deleted_at_ms IS NOT NULL
BEGIN
  UPDATE idea_sketches SET link = NULL, link_by = NULL, link_at_ms = NULL
  WHERE idea_id = NEW.id AND link IS NOT NULL;
END;
