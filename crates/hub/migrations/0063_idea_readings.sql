-- TALK-003: a recording on an idea that is being turned into text (docs/specs/client-api.md §5.21).
--
-- idea_readings: one row per recording that somebody asked the text of. The reader (services/talks)
-- sends the words in parts; `end_ms` is where the last kept one ends, and where the reader goes on
-- after a stop. `next_at_ms` is when the hub's clock looks at a reading again: parts move it on, so a
-- reading that comes due is one the reader has gone quiet about.
--
-- `attempt` goes up when a person presses Try again, and is part of the name the reader knows the job
-- by, so that a late report of an earlier attempt changes nothing. `tries` counts how often the reader
-- was asked since the last part, and the hub gives up at some point.
CREATE TABLE idea_readings (
  id            TEXT    PRIMARY KEY NOT NULL,
  idea_id       TEXT    NOT NULL REFERENCES ideas(id),
  file_id       TEXT    NOT NULL UNIQUE REFERENCES idea_files(id),
  user_id       TEXT    NOT NULL REFERENCES users(id),
  state         TEXT    NOT NULL CHECK (state IN ('reading', 'failed', 'done')),
  attempt       INTEGER NOT NULL DEFAULT 1,
  tries         INTEGER NOT NULL DEFAULT 0,
  end_ms        INTEGER NOT NULL DEFAULT 0,
  total_ms      INTEGER,
  why           TEXT,
  next_at_ms    INTEGER NOT NULL,
  talk_id       TEXT    REFERENCES idea_talks(id),
  -- Where each stretch of the finished talk was said: [[ms, byte], ...]. Never any words.
  marks         TEXT,
  created_at_ms INTEGER NOT NULL,
  CHECK ((state = 'failed') = (why IS NOT NULL)),
  CHECK ((state = 'done') = (talk_id IS NOT NULL))
);
CREATE INDEX idea_readings_due ON idea_readings(next_at_ms) WHERE state = 'reading';
CREATE INDEX idea_readings_by_idea ON idea_readings(idea_id);
CREATE INDEX idea_readings_by_talk ON idea_readings(talk_id) WHERE talk_id IS NOT NULL;

-- The words so far, as [[ms, "words"], ...]: only while a reading goes on. The finished talk is in
-- idea_talks, and these rows are then deleted, so that deleting the talk leaves no copy.
CREATE TABLE idea_reading_parts (
  reading_id TEXT    NOT NULL REFERENCES idea_readings(id),
  start_ms   INTEGER NOT NULL,
  end_ms     INTEGER NOT NULL CHECK (end_ms > start_ms),
  words      TEXT    NOT NULL,
  PRIMARY KEY (reading_id, start_ms)
) WITHOUT ROWID;

CREATE TRIGGER idea_readings_gone BEFORE DELETE ON idea_readings
BEGIN
  DELETE FROM idea_reading_parts WHERE reading_id = OLD.id;
END;

-- What is gone for good takes its reading along: an idea, a recording, and the talk that came of it.
CREATE TRIGGER ideas_purged_readings AFTER UPDATE OF purged_at_ms ON ideas
WHEN OLD.purged_at_ms IS NULL AND NEW.purged_at_ms IS NOT NULL
BEGIN
  DELETE FROM idea_readings WHERE idea_id = NEW.id;
END;
CREATE TRIGGER idea_files_purged_readings AFTER UPDATE OF purged_at_ms ON idea_files
WHEN OLD.purged_at_ms IS NULL AND NEW.purged_at_ms IS NOT NULL
BEGIN
  DELETE FROM idea_readings WHERE file_id = NEW.id;
END;
CREATE TRIGGER idea_talks_wiped_readings AFTER UPDATE OF deleted_at_ms ON idea_talks
WHEN NEW.deleted_at_ms IS NOT NULL
BEGIN
  DELETE FROM idea_readings WHERE talk_id = NEW.id;
END;
