-- M4-003: the GitHub repos a cloud workspace is made from. A JSON array of
-- {repo, branch?, issue?, dir, work_branch}: each repo is cloned into /workspace/<dir> on the
-- branch <work_branch> by the runner, which gets the same array as SM_REPOS at every start and
-- wake. NULL: a workspace with no repos (or one made before M4-003).
ALTER TABLE workspaces ADD COLUMN repos TEXT;
