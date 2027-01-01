-- APP-010: who may open live apps is decided here, and Laelaps keeps Cloudflare's list in step with it
-- (client-api.md §5.22).
--
-- members.apps_email:     the address a person opens live apps with, where it isn't the one they sign in
--                         here with (users.email). It goes with the membership.
-- org_invites.apps_email: the one that whoever joins with the invite gets.
ALTER TABLE members ADD COLUMN apps_email TEXT;
ALTER TABLE org_invites ADD COLUMN apps_email TEXT;

-- apps_gate: the one row about the account that has the apps.
-- managed:     whether its key may change who gets in, when it was last asked.
-- listed:      the addresses Cloudflare has, as far as known: a JSON array.
-- revoke:      more than 0 from before somebody is taken off the list until the sign-ins that were given are
--              ended: counted up by each who takes somebody off, cleared by whoever ended them since.
-- dirty:       counted up before Cloudflare's list is written, and cleared once what it has is known again.
-- dirty_at_ms: when it last was. Another one's call may still be on its way for a minute after that.
-- refused:     1 while the key may not change who gets in any more: then apps go live as without this.
-- words:       why the last try failed, for people.
-- asked_at_ms: when Cloudflare was last asked.
CREATE TABLE apps_gate (
  id          INTEGER PRIMARY KEY NOT NULL CHECK (id = 1),
  managed     INTEGER NOT NULL DEFAULT 0,
  listed      TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(listed)),
  revoke      INTEGER NOT NULL DEFAULT 0,
  dirty       INTEGER NOT NULL DEFAULT 0,
  dirty_at_ms INTEGER NOT NULL DEFAULT 0,
  refused     INTEGER NOT NULL DEFAULT 0,
  words       TEXT,
  asked_at_ms INTEGER NOT NULL DEFAULT 0
);
INSERT INTO apps_gate (id) VALUES (1);

-- live_releases.door: what the release does to who gets in: 'open' to everybody, 'shut' but for the list,
-- NULL: it leaves that as it is.
ALTER TABLE live_releases ADD COLUMN door TEXT CHECK (door IS NULL OR door IN ('open', 'shut'));

-- live_releases.wipe: 1 for an `off` that also deletes what the app saved. Nothing else of the app goes on
-- while it is `sending`, and one that was cut off is finished later.
ALTER TABLE live_releases ADD COLUMN wipe INTEGER NOT NULL DEFAULT 0;

-- live_apps.wipe_*: somebody wants what an app saved deleted, and it takes the yes of a second person. An
-- ask from before the app was last taken off says nothing about what was saved since.
ALTER TABLE live_apps ADD COLUMN wipe_user_id TEXT REFERENCES users(id) ON DELETE SET NULL;
ALTER TABLE live_apps ADD COLUMN wipe_at_ms INTEGER;
