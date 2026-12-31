-- M1A-017e: the per-repository switch that lets agents change CI files (.github/workflows).
-- It is on for every repository; a row with ci_files 0 turns it off for that repository.
-- repo is "owner/name", lowercase.
CREATE TABLE IF NOT EXISTS repo_settings (
    org_id TEXT NOT NULL,
    repo TEXT NOT NULL,
    ci_files INTEGER NOT NULL DEFAULT 1,
    updated_by TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, repo)
);

-- An owner whose GitHub App installation refused the workflows permission when last asked:
-- the settings page says so, and the row goes when a token with it is given.
CREATE TABLE IF NOT EXISTS github_app_gaps (
    org_id TEXT NOT NULL,
    owner TEXT NOT NULL,
    permission TEXT NOT NULL,
    seen_at_ms INTEGER NOT NULL,
    PRIMARY KEY (org_id, owner, permission)
);
