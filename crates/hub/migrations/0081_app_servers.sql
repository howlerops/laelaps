-- APP-008: an app a task shows may have a server of its own (client-api.md §5.22).
--
-- server: a JSON array of its modules' names, `index.js` among them; NULL for an app that
--         is files alone. Their bytes are in the blob bucket beside the files, under
--         apps/{org_id}/{id}/server/{n}, n being the place in `server`.
ALTER TABLE app_views ADD COLUMN server TEXT CHECK (server IS NULL OR json_valid(server));
