-- M2B-015a: a thread whose runner session closed it (`thread_close`, tunnel.md §3.4a).
--
-- Set when the runner detaches the thread, cleared when it opens the thread again. The thread
-- list leaves detached rows out unless the query asks for them (`detached=true`).

ALTER TABLE tasks ADD COLUMN detached_at TEXT;
