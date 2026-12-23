-- M6-001c: the GitHub accounts each person has connected, for the New workspace repo picker and
-- the check at workspace creation that the creator's own GitHub access can push to each repo.
--
-- github_accounts: one row per connected GitHub account; a person may have several (a personal
-- account and a work one, each with its orgs). github_id is unique: one GitHub account belongs to
-- one person here. users.github_id stays the account a person signs in with; GitHub sign-in also
-- finds a member by any row here. org_id is the org the account was connected from.
--
-- The tokens are the GitHub App's user access token (8 hours) and refresh token (6 months), each
-- sealed with the hub's master key (secrets::envelope, JSON {key_id, wrapped_key, ciphertext}) for
-- the associated data "sm-github-account/v1\0{user_id}\0{github_id}\0{access|refresh}". They are
-- NULL when the hub had no master key at the connect, or after GitHub refused them: the account
-- then shows as needing a reconnect. Times are epoch milliseconds; a NULL expiry is a token that
-- GitHub gave without one.
--
-- oauth_codes carries the sealed pair from GitHub's callback to the app's trade of the code (the
-- moment a link or a sign-in is made), and loses it at that trade, whatever its outcome. Its
-- github_id and github_login now name the account for a sign-in code too.

CREATE TABLE github_accounts (
  id                  TEXT    PRIMARY KEY NOT NULL,
  user_id             TEXT    NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  org_id              TEXT    REFERENCES orgs(id) ON DELETE SET NULL,
  github_id           INTEGER NOT NULL UNIQUE CHECK (github_id > 0),
  login               TEXT    NOT NULL CHECK (length(login) BETWEEN 1 AND 39),
  access_sealed       TEXT,
  access_expires_ms   INTEGER,
  refresh_sealed      TEXT,
  refresh_expires_ms  INTEGER,
  created_at_ms       INTEGER NOT NULL,
  updated_at_ms       INTEGER NOT NULL
);
CREATE INDEX github_accounts_by_user ON github_accounts(user_id);

ALTER TABLE oauth_codes ADD COLUMN access_sealed TEXT;
ALTER TABLE oauth_codes ADD COLUMN access_expires_ms INTEGER;
ALTER TABLE oauth_codes ADD COLUMN refresh_sealed TEXT;
ALTER TABLE oauth_codes ADD COLUMN refresh_expires_ms INTEGER;

-- The accounts people already linked (users.github_id), with no token: they show as needing a
-- reconnect, which stores one.
INSERT INTO github_accounts (id, user_id, org_id, github_id, login, created_at_ms, updated_at_ms)
SELECT 'gha_' || lower(hex(randomblob(12))), u.id,
       (SELECT m.org_id FROM members m WHERE m.user_id = u.id ORDER BY m.org_id LIMIT 1),
       u.github_id, u.github_login,
       CAST(strftime('%s', 'now') AS INTEGER) * 1000, CAST(strftime('%s', 'now') AS INTEGER) * 1000
FROM users u
WHERE u.github_id IS NOT NULL AND u.github_id > 0 AND u.github_login IS NOT NULL
  AND length(u.github_login) BETWEEN 1 AND 39;
