-- IDEA-044: a version that several people wrote together (docs/specs/client-api.md §5.21, "Writing at
-- once"). `user_id` stays whoever wrote last; `others` has everybody else, as a JSON list of `{id, name}`,
-- and is NULL where one person wrote it.
ALTER TABLE idea_versions ADD COLUMN others TEXT;
