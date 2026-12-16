-- M2-004: the A2A edge in. `agents` is the org's registry of agents: `local` (a harness on one
-- of the org's own devices), `managed` (a runner the hub launches, M4-007) and `byo` (an outside
-- A2A agent, by URL). Only `byo` agents have a URL; the other two reach the hub through their
-- tunnel, so they skip the URL and SSRF checks.
--
-- 0002 let `managed` agents have a URL (`(kind = 'local') = (url IS NULL)`). SQLite cannot
-- change a CHECK in place, so the table is rebuilt with `(kind = 'byo') = (url IS NOT NULL)` and
-- the fetched card's metadata:
--   card_url            where the card came from (after redirects);
--   card_etag           sent back as If-None-Match on refresh;
--   card_fetched_at_ms  the last fetch that gave a card or a 304;
--   card_expires_at_ms  fetched_at + the card's Cache-Control max-age (capped at a day);
--   card_kid, card_alg  the key that signed the card, pinned at the first signed fetch: a later
--                       card must be signed by that kid, or the refresh is refused.
-- Nothing referenced `agents` and no code wrote it before this migration, so the old card
-- columns are dropped and a `managed` row's URL (if any) is cleared.

CREATE TABLE agents_new (
  id                  TEXT    PRIMARY KEY NOT NULL,
  org_id              TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  kind                TEXT    NOT NULL CHECK (kind IN ('local', 'managed', 'byo')),
  name                TEXT    NOT NULL,
  url                 TEXT,
  device_id           TEXT    REFERENCES devices(id) ON DELETE SET NULL,
  card_json           TEXT    CHECK (card_json IS NULL OR json_valid(card_json)),
  card_url            TEXT,
  card_etag           TEXT,
  card_fetched_at_ms  INTEGER,
  card_expires_at_ms  INTEGER,
  card_kid            TEXT,
  card_alg            TEXT,
  created_at          TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  updated_at          TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
  -- Only BYO agents have a URL, and every BYO agent has one.
  CHECK ((kind = 'byo') = (url IS NOT NULL)),
  -- A pinned key has both its id and its algorithm.
  CHECK ((card_kid IS NULL) = (card_alg IS NULL)),
  UNIQUE (org_id, name)
);

INSERT INTO agents_new (id, org_id, kind, name, url, device_id, created_at, updated_at)
  SELECT id, org_id, kind, name, CASE WHEN kind = 'byo' THEN url END, device_id, created_at,
         updated_at
  FROM agents;

DROP TABLE agents;
ALTER TABLE agents_new RENAME TO agents;
CREATE INDEX agents_by_device ON agents(device_id);
