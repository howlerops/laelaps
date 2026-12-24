-- CTX-003: knowledge-ops as the permanent home of shared context (docs/specs/client-api.md §5.20).
-- Laelaps keeps the working copy that notes and searches read, so no task waits for knowledge-ops.
--
-- context_homes: one row per org, once someone connected it: the knowledge-ops workspace its
-- entries live in, cursor (the last change read from it), and when the sync may run again.
-- running_until_ms is the lease of a sync under way; failures counts the ones in a row that got no
-- answer.
CREATE TABLE context_homes (
  org_id           TEXT    PRIMARY KEY NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  slug             TEXT,
  name             TEXT,
  cursor           INTEGER NOT NULL DEFAULT 0,
  pulled_at_ms     INTEGER,
  running_until_ms INTEGER NOT NULL DEFAULT 0,
  next_try_ms      INTEGER NOT NULL DEFAULT 0,
  failures         INTEGER NOT NULL DEFAULT 0
);

-- context_tokens: each person's own knowledge-ops token, sealed with the hub's master key
-- (secrets::envelope, JSON {key_id, wrapped_key, ciphertext}) for the associated data
-- "sm-context-token/v1\0{org_id}\0{user_id}". An entry is saved with the token of the person who
-- kept it. state: `checking` until knowledge-ops first answers it, `ok`, `refused` (missing,
-- expired or revoked there) or `elsewhere` (a token of another workspace than the org's).
CREATE TABLE context_tokens (
  org_id        TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  user_id       TEXT    NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  token_sealed  TEXT    NOT NULL,
  state         TEXT    NOT NULL DEFAULT 'checking'
                CHECK (state IN ('checking', 'ok', 'refused', 'elsewhere')),
  person        TEXT,
  added_at_ms   INTEGER NOT NULL,
  expires_at_ms INTEGER NOT NULL,
  PRIMARY KEY (org_id, user_id)
);

-- remote_id is the entry's id in knowledge-ops, remote_rev its revision there as last seen, and
-- synced_version the version of this copy that knowledge-ops has. An entry waits to be sent while
-- version > synced_version. theirs holds knowledge-ops's copy (JSON) while both changed and a
-- person has not picked one; sync_error why knowledge-ops refused it (sent again once it changes).
-- by_name is the author of an entry that came from knowledge-ops.
ALTER TABLE context_entries ADD COLUMN remote_id TEXT;
ALTER TABLE context_entries ADD COLUMN remote_rev INTEGER;
ALTER TABLE context_entries ADD COLUMN synced_version INTEGER NOT NULL DEFAULT 0;
ALTER TABLE context_entries ADD COLUMN theirs TEXT;
ALTER TABLE context_entries ADD COLUMN sync_error TEXT;
ALTER TABLE context_entries ADD COLUMN by_name TEXT;
CREATE UNIQUE INDEX context_entries_by_remote ON context_entries(org_id, remote_id)
  WHERE remote_id IS NOT NULL;
