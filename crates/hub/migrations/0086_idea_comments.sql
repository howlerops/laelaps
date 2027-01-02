-- IDEA-046: comments on the page of an idea, and changes that somebody suggests (docs/specs/client-api.md
-- §5.21).
--
-- on_id:        the comment this one answers; NULL for one on the page itself. An answer is on no answer.
-- quote:        the words of the page it is about, as the page is written; '' for the whole page, or an
--               answer. before_quote and after_quote are what stood around them: the words are found again
--               by these, and not by a place, so the page can go on changing.
-- version:      the number of the version of the page that has the words there; NULL where none that was
--               saved by then does. A change is accepted where that version's words went since.
-- change:       for a suggested change, what the words would become ('' takes them out).
-- state:        a comment is open or done, a suggested change open, accepted or declined. An answer that
--               suggests nothing stays open.
-- asked_by, asked_at_ms: who last sent it to their own agent. No agent starts on it by itself.
-- deleted_*:    its words are gone for good, and who did that stays.
CREATE TABLE idea_comments (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  id            TEXT    NOT NULL UNIQUE,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  on_id         TEXT    REFERENCES idea_comments(id),
  quote         TEXT    NOT NULL DEFAULT '',
  before_quote  TEXT    NOT NULL DEFAULT '',
  after_quote   TEXT    NOT NULL DEFAULT '',
  version       INTEGER,
  words         TEXT    NOT NULL,
  change        TEXT,
  user_id       TEXT    NOT NULL REFERENCES users(id),
  agent         TEXT,
  created_at_ms INTEGER NOT NULL,
  state         TEXT    NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'done', 'accepted', 'declined')),
  state_by      TEXT    REFERENCES users(id),
  state_at_ms   INTEGER,
  asked_by      TEXT    REFERENCES users(id),
  asked_at_ms   INTEGER,
  deleted_by    TEXT    REFERENCES users(id),
  deleted_at_ms INTEGER,
  CHECK (change IS NOT NULL OR state IN ('open', 'done')),
  CHECK (change IS NULL OR state <> 'done'),
  CHECK ((state_by IS NULL) = (state_at_ms IS NULL)),
  CHECK ((asked_by IS NULL) = (asked_at_ms IS NULL)),
  CHECK ((deleted_by IS NULL) = (deleted_at_ms IS NULL)),
  CHECK (deleted_at_ms IS NULL OR (words = '' AND quote = '' AND before_quote = '' AND after_quote = ''
                                   AND COALESCE(change, '') = ''))
);
CREATE INDEX idea_comments_by_idea ON idea_comments(idea_id, seq);
CREATE INDEX idea_comments_open ON idea_comments(idea_id) WHERE state = 'open' AND deleted_at_ms IS NULL;
CREATE INDEX idea_comments_answers ON idea_comments(on_id) WHERE on_id IS NOT NULL;

-- What somebody wrote never changes under their name.
CREATE TRIGGER idea_comments_only_wiped BEFORE UPDATE ON idea_comments
WHEN OLD.deleted_at_ms IS NOT NULL
  OR NEW.id IS NOT OLD.id OR NEW.idea_id IS NOT OLD.idea_id OR NEW.on_id IS NOT OLD.on_id
  OR NEW.user_id IS NOT OLD.user_id OR NEW.agent IS NOT OLD.agent
  OR NEW.created_at_ms IS NOT OLD.created_at_ms OR NEW.version IS NOT OLD.version
  OR (NEW.deleted_at_ms IS NULL AND (NEW.words IS NOT OLD.words OR NEW.quote IS NOT OLD.quote
      OR NEW.before_quote IS NOT OLD.before_quote OR NEW.after_quote IS NOT OLD.after_quote
      OR NEW.change IS NOT OLD.change))
BEGIN
  SELECT RAISE(ABORT, 'the words of a comment never change; they can only be deleted');
END;

-- The change that somebody accepted, for the version that has it. One statement makes the version and
-- marks the change (crates/hub/src/ideas/mod.rs, `add`), so it is never on the page twice.
ALTER TABLE idea_versions ADD COLUMN suggestion_id TEXT REFERENCES idea_comments(id);

CREATE TRIGGER idea_versions_accepted AFTER INSERT ON idea_versions WHEN NEW.suggestion_id IS NOT NULL
BEGIN
  UPDATE idea_comments SET state = 'accepted', state_by = NEW.user_id, state_at_ms = NEW.created_at_ms
  WHERE id = NEW.suggestion_id;
  -- The comment that asked for it is done with it, unless another change is still on offer there.
  UPDATE idea_comments SET state = 'done', state_by = NEW.user_id, state_at_ms = NEW.created_at_ms
  WHERE id = (SELECT on_id FROM idea_comments WHERE id = NEW.suggestion_id)
    AND state = 'open' AND change IS NULL AND deleted_at_ms IS NULL
    AND NOT EXISTS (SELECT 1 FROM idea_comments o WHERE o.on_id = idea_comments.id
                    AND o.change IS NOT NULL AND o.state = 'open' AND o.deleted_at_ms IS NULL);
END;

-- An idea that is deleted for good takes its comments along.
CREATE TRIGGER ideas_purged_comments AFTER UPDATE OF purged_at_ms ON ideas
WHEN OLD.purged_at_ms IS NULL AND NEW.purged_at_ms IS NOT NULL
BEGIN
  UPDATE idea_comments
  SET words = '', quote = '', before_quote = '', after_quote = '',
      change = CASE WHEN change IS NULL THEN NULL ELSE '' END,
      deleted_by = NEW.deleted_by, deleted_at_ms = NEW.deleted_at_ms
  WHERE idea_id = NEW.id AND deleted_at_ms IS NULL;
END;
