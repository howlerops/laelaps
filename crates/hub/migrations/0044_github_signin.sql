-- M2-003i: Sign in with GitHub again, through the Laelaps GitHub App, beside the email sign-in.
-- The tables of 0014 (oauth_requests, oauth_codes) come back into use; two things are new:
--
-- - oauth_requests.link_user_id: set when a signed-in member started the flow to link their
--   GitHub account (POST /v1/auth/github/link) instead of signing in. The callback then only
--   records which GitHub account came back; nothing is linked until the app that started it
--   trades the code with its PKCE verifier.
-- - oauth_codes.github_id and github_login: the GitHub account a link code carries, applied at
--   that trade. A sign-in code leaves them NULL.

ALTER TABLE oauth_requests ADD COLUMN link_user_id TEXT REFERENCES users(id) ON DELETE CASCADE;
ALTER TABLE oauth_codes ADD COLUMN github_id INTEGER;
ALTER TABLE oauth_codes ADD COLUMN github_login TEXT;
