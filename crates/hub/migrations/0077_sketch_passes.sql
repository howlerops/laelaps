-- IDEA-043: what opens a sketch for a signed-in person while its link is off (client-api.md §5.21), on
-- the address sketches have (crates/sketch-worker), by its hash alone. A `ticket` is in the address
-- that a press on Open makes: it works once, within two minutes. It becomes a `visit`, a cookie of that
-- person's browser, for that one sketch. Both end when the person signs out where they pressed, or
-- leaves the org, and when the sketch or its idea is deleted. The same way as app_passes (0074).
CREATE TABLE sketch_passes (
  hash          TEXT    PRIMARY KEY NOT NULL CHECK (length(hash) = 64),
  kind          TEXT    NOT NULL CHECK (kind IN ('ticket', 'visit')),
  sketch_id     TEXT    NOT NULL REFERENCES idea_sketches(id) ON DELETE CASCADE,
  user_id       TEXT    NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  session_id    TEXT,
  expires_at_ms INTEGER NOT NULL
);
CREATE INDEX sketch_passes_by_expiry ON sketch_passes(expires_at_ms);
CREATE INDEX sketch_passes_by_sketch ON sketch_passes(sketch_id);
