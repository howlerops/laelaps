-- The person's UI profile (docs/ux/standard.md §11, `sm ui push`): one JSON document per user
-- with the declarative files of ~/.config/sprite-machine/ui (settings, keys, themes, layouts,
-- commands), validated by the hub (crates/hub/src/uiprofile) before it is stored, at most
-- 256 KB. `version` counts the writes since the profile was last reset; `etag` is the first 16
-- bytes of the SHA-256 of `profile`, hex, for `If-None-Match` and `If-Match`. Times are epoch
-- milliseconds: the hub passes its clock in.

CREATE TABLE ui_profiles (
  user_id        TEXT    PRIMARY KEY NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  profile        TEXT    NOT NULL CHECK (length(profile) <= 262144),
  version        INTEGER NOT NULL CHECK (version >= 1),
  etag           TEXT    NOT NULL,
  updated_at_ms  INTEGER NOT NULL
);
