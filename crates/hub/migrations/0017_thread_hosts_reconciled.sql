-- M2-010g: when the cron reconcile of the task index last visited each hosted thread.
--
-- Each pass takes hosted threads with no index row first, then the ones visited longest ago
-- (0 = never), and stamps the ones it visited. Successive passes therefore walk every hosted
-- thread, however large the org, instead of re-checking the most recently changed 200.

ALTER TABLE thread_hosts ADD COLUMN reconciled_at_ms INTEGER NOT NULL DEFAULT 0;
CREATE INDEX thread_hosts_by_reconcile ON thread_hosts(reconciled_at_ms, thread_id);
