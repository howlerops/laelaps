-- APP-007: an app somebody wants on the internet for the first time, while it waits for the yes of a
-- second person (client-api.md §5.22). One for each app; `place` is app_views.place.
CREATE TABLE live_asks (
  org_id        TEXT    NOT NULL REFERENCES orgs(id) ON DELETE CASCADE,
  place         TEXT    NOT NULL,
  view_id       TEXT    NOT NULL REFERENCES app_views(id) ON DELETE CASCADE,
  user_id       TEXT    NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  created_at_ms INTEGER NOT NULL,
  PRIMARY KEY (org_id, place)
);
