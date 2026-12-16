-- M2-009a: one row per attachment, which also holds its idempotency record.
--
-- POST /v1/attachments used to keep the idempotency record as an R2 object, read and then written,
-- so two concurrent requests with one Idempotency-Key could both miss the read and make two
-- attachments. The row is inserted before the answer goes out, and UNIQUE (org_id, user_id,
-- idempotency_key) lets exactly one insert win; the loser replays the winner's answer.
--
-- uploaded_ms is set when the signed PUT stores the bytes. The cron trigger deletes rows, and any
-- blob, of attachments with no upload a day after creation, when their upload URL has expired.
-- After the 24-hour idempotency window a key may be used again: the old row's idempotency_key is
-- set to NULL (NULLs never clash under UNIQUE) and the new request inserts its own row.

CREATE TABLE attachments (
  attachment_id   TEXT    PRIMARY KEY,
  org_id          TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  user_id         TEXT    NOT NULL,
  idempotency_key TEXT,
  request_hash    TEXT    NOT NULL,
  response_json   TEXT    NOT NULL CHECK (json_valid(response_json)),
  created_ms      INTEGER NOT NULL,
  uploaded_ms     INTEGER,
  UNIQUE (org_id, user_id, idempotency_key)
);
CREATE INDEX attachments_not_uploaded ON attachments(created_ms) WHERE uploaded_ms IS NULL;
