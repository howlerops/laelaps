-- IDEA-004: a wording that an agent wrote (docs/specs/client-api.md §5.21).
--
-- `agent` names the agent that saved the version for the person in `user_id`; NULL is the person's
-- own hand. It never changes, like the rest of a version, so the trigger of 0053 guards it too.
ALTER TABLE idea_versions ADD COLUMN agent TEXT CHECK (agent IS NULL OR length(agent) BETWEEN 1 AND 128);

DROP TRIGGER idea_versions_only_wiped;
CREATE TRIGGER idea_versions_only_wiped BEFORE UPDATE ON idea_versions
WHEN OLD.deleted_at_ms IS NOT NULL OR NEW.deleted_at_ms IS NULL
  OR NEW.seq IS NOT OLD.seq OR NEW.id IS NOT OLD.id OR NEW.idea_id IS NOT OLD.idea_id
  OR NEW.number IS NOT OLD.number OR NEW.base IS NOT OLD.base
  OR NEW.user_id IS NOT OLD.user_id OR NEW.created_at_ms IS NOT OLD.created_at_ms
  OR NEW.agent IS NOT OLD.agent
BEGIN
  SELECT RAISE(ABORT, 'a version of an idea never changes; its words can only be deleted');
END;
