-- Email sign-in (magic link): the only browser and app sign-in. `POST /v1/auth/email/start`
-- mails a one-time link to the one allowed address (the SIGNIN_EMAIL secret); `POST
-- /v1/auth/email/redeem` trades the link's token for a session. Only the SHA-256 of the token is
-- stored. A token lives 15 minutes and is used at most once (`used_at_ms`). Times are epoch
-- milliseconds: the hub passes its clock in, so expiry is testable.
--
-- The tables of the removed sign-ins (signin_links and browser_pairings from 0011, oauth_requests
-- and oauth_codes from 0014) are left in place, unused: no migration drops them.

CREATE TABLE email_signin_tokens (
  id             TEXT    PRIMARY KEY NOT NULL,
  token_hash     TEXT    NOT NULL UNIQUE CHECK (length(token_hash) = 64),
  email          TEXT    NOT NULL,
  created_at_ms  INTEGER NOT NULL,
  expires_at_ms  INTEGER NOT NULL,
  used_at_ms     INTEGER
);
CREATE INDEX email_signin_tokens_by_expiry ON email_signin_tokens(expires_at_ms);
