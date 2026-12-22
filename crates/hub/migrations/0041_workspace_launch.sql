-- M4-007b: a cloud workspace launched with a task. pending_task is the task given to
-- POST /v1/workspaces while it waits to be started (a JSON object {prompt, title?, agent,
-- permission_mode?}); it is cleared once the task's thread is made on the workspace's sandbox
-- machine. launch_thread_id is that thread. Both NULL: a workspace made without a task.
ALTER TABLE workspaces ADD COLUMN pending_task TEXT;
ALTER TABLE workspaces ADD COLUMN launch_thread_id TEXT;
