-- AUTH-010: an invite is for a GitHub account, and a login can change hands. `github_id` is the
-- account's numeric id, as GitHub gave it for the login when the invite was made; GitHub sign-in
-- then takes the invite by it alone. NULL: GitHub was not asked, and the login decides, for a
-- week at most (`members::accept`).

ALTER TABLE org_invites ADD COLUMN github_id INTEGER;

-- A person's own computer is theirs to run tasks on (`machines::owner`). Machines made with the
-- admin API had nobody on record: the audit log says who made each.
UPDATE machines SET approved_by_user_id = (
  SELECT a.actor_user_id FROM audit_log a
  WHERE a.action = 'machine.create' AND a.target_id = machines.id AND a.org_id = machines.org_id
  ORDER BY a.seq LIMIT 1)
WHERE approved_by_user_id IS NULL AND kind = 'local';
