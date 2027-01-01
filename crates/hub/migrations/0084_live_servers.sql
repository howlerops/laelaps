-- APP-009: an app with a server of its own goes live too, for the people who sign in alone
-- (client-api.md §5.22).
--
-- server_upload: Cloudflare's id of the version of its server, in the Worker that has no address.
-- sign_in:       for a version with a server, the sign-in its front asks for: JSON {team, aud}, both
--                Cloudflare's. NULL for files alone.
-- closed:        whether its address asked a stranger to sign in when it was looked at. Always 1 with a
--                server.
ALTER TABLE live_releases ADD COLUMN server_upload TEXT;
ALTER TABLE live_releases ADD COLUMN sign_in TEXT CHECK (sign_in IS NULL OR json_valid(sign_in));
ALTER TABLE live_releases ADD COLUMN closed INTEGER NOT NULL DEFAULT 0;
