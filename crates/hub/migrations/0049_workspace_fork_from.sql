-- M4-013a: a cloud workspace that is a fork of another of its owner's workspaces. At each start
-- the Workspace Worker copies that workspace's project files (/workspace) and kept tools folder
-- (/home/harness/.local) into the new container before the runner goes on. Never a sign-in or
-- the runner's state: those move with login_from only. NULL: not a fork. An id, never a path.
ALTER TABLE workspaces ADD COLUMN fork_from TEXT;
