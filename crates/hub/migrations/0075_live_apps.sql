-- APP-004: the apps that are live on the internet, and what went live when (client-api.md §5.22).
--
-- live_apps: one address each. `place` is which app it is (app_views.place). `name` is the first part of
-- its address, and the name of its Worker in the Cloudflare account that has apps alone: it is never
-- given to another app. `made`: whether a Worker of that name was asked for, so that one there is ours.
CREATE TABLE live_apps (
  id            TEXT    PRIMARY KEY NOT NULL,
  org_id        TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  place         TEXT    NOT NULL,
  name          TEXT    NOT NULL UNIQUE,
  title         TEXT    NOT NULL,
  url           TEXT    NOT NULL,
  made          INTEGER NOT NULL DEFAULT 0,
  created_at_ms INTEGER NOT NULL,
  UNIQUE (org_id, place)
);

-- live_releases: each change of what is live, in order.
-- kind:    `ship` new files; `undo` an earlier version again; `off` the address stops answering.
-- version: which files: the number of the `ship` that sent them first. An `off` keeps the last one's.
-- state:   `sending`: on its way, or it isn't known yet how it went; `checking`: Cloudflare has it, and the public page is
--          looked at until it is right; `live`; `failed`: what was live before still is.
-- upload:  Cloudflare's id of that version, which an undo goes back to.
-- checks:  what the public page has to answer: a JSON array of {path, type, sha256}.
-- words:   why it failed, for people.
CREATE TABLE live_releases (
  app_id        TEXT    NOT NULL REFERENCES live_apps(id) ON DELETE CASCADE,
  number        INTEGER NOT NULL CHECK (number > 0),
  kind          TEXT    NOT NULL CHECK (kind IN ('ship', 'undo', 'off')),
  version       INTEGER NOT NULL,
  state         TEXT    NOT NULL CHECK (state IN ('sending', 'checking', 'live', 'failed')),
  view_id       TEXT,
  upload        TEXT,
  checks        TEXT    NOT NULL DEFAULT '[]' CHECK (json_valid(checks)),
  words         TEXT,
  user_id       TEXT    REFERENCES users(id) ON DELETE SET NULL,
  created_at_ms INTEGER NOT NULL,
  PRIMARY KEY (app_id, number)
);
-- One at a time: of two presses at once, one sends.
CREATE UNIQUE INDEX live_releases_sending ON live_releases(app_id) WHERE state = 'sending';
