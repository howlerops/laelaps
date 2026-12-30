-- CTX-004: shared context lives in Laelaps alone, and nothing a person wrote there is lost to a
-- later change (docs/specs/client-api.md §5.20).
--
-- context_words: every wording an entry had before the one it has now. A trigger writes them, in
-- the statement that changes the entry, so no route can change words without leaving the old ones.
-- version is the entry's while it said this; changed_by and changed_at_ms say who changed it next,
-- and when.
CREATE TABLE context_words (
  entry_id      TEXT    NOT NULL REFERENCES context_entries(id) ON DELETE CASCADE,
  version       INTEGER NOT NULL,
  kind          TEXT    NOT NULL,
  title         TEXT    NOT NULL,
  body          TEXT    NOT NULL,
  changed_by    TEXT    REFERENCES users(id) ON DELETE SET NULL,
  changed_at_ms INTEGER NOT NULL,
  PRIMARY KEY (entry_id, version)
);

-- changed_by is who made the entry's latest change (user_id stays who kept it). saved_key is the
-- Idempotency-Key it was written with: the same save sent twice is one entry.
ALTER TABLE context_entries ADD COLUMN changed_by TEXT REFERENCES users(id) ON DELETE SET NULL;
ALTER TABLE context_entries ADD COLUMN saved_key TEXT;
CREATE UNIQUE INDEX context_entries_by_key ON context_entries(org_id, user_id, saved_key)
  WHERE saved_key IS NOT NULL;

CREATE TRIGGER context_words_stay AFTER UPDATE OF kind, title, body ON context_entries
WHEN OLD.kind IS NOT NEW.kind OR OLD.title IS NOT NEW.title OR OLD.body IS NOT NEW.body
BEGIN
  INSERT INTO context_words (entry_id, version, kind, title, body, changed_by, changed_at_ms)
  VALUES (OLD.id, OLD.version, OLD.kind, OLD.title, OLD.body, NEW.changed_by, NEW.updated_at_ms);
END;

-- An entry that takes the place of another does so in the statement that keeps it: there is never
-- a moment, or a failure, that leaves both kept or neither.
CREATE TRIGGER context_replaces_new AFTER INSERT ON context_entries
WHEN NEW.state = 'kept' AND NEW.replaces IS NOT NULL
BEGIN
  UPDATE context_entries
  SET state = 'replaced', replaced_by = NEW.id, changed_by = NEW.changed_by,
      version = version + 1, updated_at_ms = NEW.updated_at_ms
  WHERE id = NEW.replaces AND org_id = NEW.org_id AND project = NEW.project AND state = 'kept';
END;
CREATE TRIGGER context_replaces_kept AFTER UPDATE OF state ON context_entries
WHEN OLD.state = 'suggested' AND NEW.state = 'kept' AND NEW.replaces IS NOT NULL
BEGIN
  UPDATE context_entries
  SET state = 'replaced', replaced_by = NEW.id, changed_by = NEW.changed_by,
      version = version + 1, updated_at_ms = NEW.updated_at_ms
  WHERE id = NEW.replaces AND org_id = NEW.org_id AND project = NEW.project AND state = 'kept';
END;

-- An entry deleted for good takes its old wordings with it (the cascade above) and every stored
-- note that told a task about it.
CREATE TRIGGER context_entries_erased AFTER DELETE ON context_entries
BEGIN
  DELETE FROM context_notes WHERE org_id = OLD.org_id AND instr(entry_ids, '"' || OLD.id || '"') > 0;
END;

-- What 0071 added for knowledge-ops is not read any more: context_homes, context_tokens (nobody
-- ever connected one) and the columns remote_id, remote_rev, synced_version, theirs, sync_error and
-- by_name. They go in a later migration, since the Workers that are live while this one runs still
-- name them.
