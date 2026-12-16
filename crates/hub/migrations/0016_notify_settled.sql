-- M2-011b: subscriptions a NOTIFY queue message already went to, kept only when the message has
-- to be retried.
--
-- A job whose send partly fails re-queues a follow-up with the pending subscriptions only. When
-- that re-queue itself fails, the consumer retries the original message, and without a record the
-- retry would send again to the subscriptions it already reached. So before the retry the consumer
-- writes the settled subscription ids (delivered, gone or failed for good) under the queue's
-- message id, which stays the same across retries, and the retry skips them. The rows of a message
-- are deleted once it is acknowledged; the cron trigger deletes any left after a day. Ids only.

CREATE TABLE notify_settled (
  message_id      TEXT    NOT NULL,
  subscription_id TEXT    NOT NULL,
  created_at_ms   INTEGER NOT NULL,
  PRIMARY KEY (message_id, subscription_id)
);
CREATE INDEX notify_settled_by_age ON notify_settled(created_at_ms);
