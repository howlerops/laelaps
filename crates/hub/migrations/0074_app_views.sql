-- APP-003: the apps a cloud task shows (client-api.md §5.22). A row is one copy of the built app's
-- files as they were when the agent showed it; the files are in the blob bucket, under
-- apps/{org_id}/{id}/{n}, n being the place in `files`.
--
-- files:      a JSON array of {path, type, size}.
-- place:      which app it is, so that a later task's copy is known as the same one: `owner/repo:folder`
--             for a folder of a repo, `thread_id:folder` for any other.
-- commit_sha: the commit the folder was at, when it is in a repo; `changed`: with changes on top.
-- wiped:      its files are gone: a newer one took its room, or its task was deleted.
CREATE TABLE app_views (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  id            TEXT    NOT NULL UNIQUE,
  org_id        TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  thread_id     TEXT    NOT NULL,
  number        INTEGER NOT NULL CHECK (number > 0),
  place         TEXT    NOT NULL,
  title         TEXT    NOT NULL,
  files         TEXT    NOT NULL CHECK (json_valid(files)),
  bytes         INTEGER NOT NULL,
  commit_sha    TEXT,
  changed       INTEGER NOT NULL DEFAULT 0,
  user_id       TEXT    NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  agent         TEXT,
  created_at_ms INTEGER NOT NULL,
  wiped         INTEGER NOT NULL DEFAULT 0,
  UNIQUE (org_id, thread_id, number)
);

-- What opens a view on the address apps have (crates/app-worker), by its hash alone. A `ticket` is in
-- the link a signed-in person's press makes: it works once, within two minutes. It becomes a `visit`,
-- a cookie of that person's browser; and each time the visit opens the app, its files are read with a
-- `frame`. All of them end when the person signs out where they pressed, or leaves the org.
CREATE TABLE app_passes (
  hash          TEXT    PRIMARY KEY NOT NULL CHECK (length(hash) = 64),
  kind          TEXT    NOT NULL CHECK (kind IN ('ticket', 'visit', 'frame')),
  view_id       TEXT    NOT NULL REFERENCES app_views(id) ON DELETE CASCADE,
  user_id       TEXT    NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  session_id    TEXT,
  expires_at_ms INTEGER NOT NULL
);
CREATE INDEX app_passes_by_expiry ON app_passes(expires_at_ms);
CREATE INDEX app_passes_by_view ON app_passes(view_id);
