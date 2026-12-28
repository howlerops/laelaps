-- IDEA-037: a detour is an idea that went off from another one (docs/specs/client-api.md §5.21).
--
-- It has a page, talks, files and questions of its own like any idea; this row says what it is a detour
-- of, and what became of it. `thought_id` is the thought it went off on, if it was one: only while that
-- thought is there are its words shown, so it is no reference.
CREATE TABLE idea_detours (
  idea_id       TEXT    PRIMARY KEY NOT NULL REFERENCES ideas(id),
  of_id         TEXT    NOT NULL REFERENCES ideas(id),
  thought_id    TEXT,
  user_id       TEXT    NOT NULL REFERENCES users(id),
  created_at_ms INTEGER NOT NULL,
  -- open: still going. back: something of it was brought back. dropped: nothing will be. own: an idea
  -- of its own now, with a link between the two.
  state         TEXT    NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'back', 'dropped', 'own')),
  state_by      TEXT    REFERENCES users(id),
  state_at_ms   INTEGER,
  CHECK (idea_id <> of_id),
  CHECK ((state_by IS NULL) = (state_at_ms IS NULL))
);
CREATE INDEX idea_detours_of ON idea_detours(of_id);
