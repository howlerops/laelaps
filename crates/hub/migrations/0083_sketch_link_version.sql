-- IDEA-045: the link of a sketch shows the version that somebody shared, and goes on showing it when an
-- agent saves a newer one (docs/specs/client-api.md §5.21). Until now it opened the newest.
--
-- link_number: the version the link shows; NULL while the link is off. A link that is on already goes
--              back to the version that was newest when it was turned on: nobody shared a later one.
ALTER TABLE idea_sketches ADD COLUMN link_number INTEGER;

UPDATE idea_sketches
SET link_number = (SELECT MAX(number) FROM idea_sketch_versions
                   WHERE sketch_id = idea_sketches.id AND created_at_ms <= idea_sketches.link_at_ms)
WHERE link IS NOT NULL;

-- A link that is turned on without a word of the version (by the hub that ran before this one) shows the
-- newest there is then.
CREATE TRIGGER idea_sketches_link_shows AFTER UPDATE OF link ON idea_sketches
WHEN NEW.link IS NOT NULL AND NEW.link_number IS NULL
BEGIN
  UPDATE idea_sketches
  SET link_number = (SELECT MAX(number) FROM idea_sketch_versions WHERE sketch_id = NEW.id)
  WHERE id = NEW.id;
END;

-- Turned off, in whatever way, it shows nothing. (The row of a deleted sketch never changes again.)
CREATE TRIGGER idea_sketches_link_off AFTER UPDATE OF link ON idea_sketches
WHEN NEW.link IS NULL AND NEW.link_number IS NOT NULL AND NEW.deleted_at_ms IS NULL
BEGIN
  UPDATE idea_sketches SET link_number = NULL WHERE id = NEW.id;
END;
