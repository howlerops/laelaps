# Hub: disaster recovery

Scope: the production hub (`sm-hub-production` Worker, `[env.production]` of
`crates/hub/wrangler.toml`) and what it stores: D1 `sm-hub`, R2 `sm-hub-blobs` and
`sm-workspace-backups`, Durable Object SQLite storage (Thread, Machine, Flow, Workspace), queue
`sm-hub-notify`. Run commands from `crates/hub/` with `CLOUDFLARE_API_TOKEN` and
`CLOUDFLARE_ACCOUNT_ID` set. Never paste tokens or the account id into a log, a commit or a ticket.

## Targets

| Data | Mechanism | RPO | RTO |
| ---- | --------- | --- | --- |
| D1 `sm-hub` (users, orgs, devices, machines, task index) | D1 Time Travel (point in time; 30 days on the paid plan, 7 on free). No job exports the whole database: a copy outside Time Travel exists only if somebody made one by hand (below) | Seconds with Time Travel; without it, the last export by hand | 15 minutes (restore is in place) |
| Shared context in D1 (`context_entries`, `context_words`) | Also a weekly copy in R2 `sm-hub-backups`, `context/`, by `context-backup.yml`, kept 8 weeks | Up to 7 days from a copy | 15 minutes |
| R2 `sm-hub-blobs` (attachments) | Not versioned. Optional second copy (below) | Last object write, or last sync | Hours, manual |
| R2 `sm-workspace-backups` (Workspace DirectoryBackup) | The bucket is the backup; kept 30 days once the lifecycle rule below is set (`wrangler r2 bucket lifecycle list sm-workspace-backups` shows it) | The last `backup()` of each workspace | 30 minutes per workspace |
| Thread / Machine / Flow DO storage | No point-in-time restore for DO SQLite | The whole object history is at risk | See "Durable Object data" |
| Worker code and config | Git (`v2`) | The last commit | 15 minutes: re-run `deploy-hub` |
| Secrets | A password-manager entry per secret (names in docs/ops/hub.md) | n/a | 10 minutes: `wrangler secret put` |

These are targets, not measurements. Measure them in the drill below and record the result in the
log at the bottom.

## D1: Time Travel restore drill

Time Travel records every change. A restore rewinds the database in place and is itself undoable:
it reports the bookmark from before the restore.

1. Note the current state and a bookmark to return to:

   ```
   wrangler d1 time-travel info sm-hub --env production
   ```

2. Restore to a timestamp or a bookmark:

   ```
   wrangler d1 time-travel restore sm-hub --env production --timestamp=2026-10-29T12:00:00Z
   wrangler d1 time-travel restore sm-hub --env production --bookmark=<bookmark>
   ```

   Wrangler asks for confirmation and prints the previous bookmark. Keep it.

3. Undo a wrong restore by restoring to that previous bookmark:

   ```
   wrangler d1 time-travel restore sm-hub --env production --bookmark=<previous-bookmark>
   ```

4. Check: `wrangler d1 migrations list DB --remote --env production`, a count query with
   `wrangler d1 execute DB --remote --env production --command "SELECT count(*) FROM users"`, then
   `curl -fsS "$HUB_URL/healthz"`.

Drill (quarterly, and after a schema-changing release): do it on a throwaway database, never on
production.

```
wrangler d1 create sm-hub-drill
wrangler d1 migrations apply sm-hub-drill --remote     # with a temporary config whose DB binding points at sm-hub-drill
wrangler d1 time-travel info sm-hub-drill              # note bookmark A
wrangler d1 execute sm-hub-drill --remote --command "CREATE TABLE drill(x); INSERT INTO drill VALUES (1)"
wrangler d1 time-travel restore sm-hub-drill --bookmark=<bookmark A>
wrangler d1 execute sm-hub-drill --remote --command "SELECT name FROM sqlite_master WHERE name='drill'"   # expect no rows
wrangler d1 delete sm-hub-drill
```

Record the time from "decide" to a 200 from `/healthz` (RTO) and the gap between the incident and
the restored state (RPO). Time Travel does not survive `d1 delete`: export first.

## D1: export to R2 (outside Time Travel)

```
wrangler d1 export sm-hub --remote --env production --output=sm-hub-<utc-date>.sql
wrangler r2 object put sm-workspace-backups/d1-exports/sm-hub-<utc-date>.sql --file=sm-hub-<utc-date>.sql --remote
```

By hand: nothing runs this on a schedule. Do it before anything Time Travel does not cover, such as
deleting the database, and delete the file and the object once it is no longer needed: an export holds
every table, words people deleted for good included, until somebody deletes it. Restore into a new database:
`wrangler d1 create sm-hub-restore`, `wrangler d1 execute sm-hub-restore --remote --file=<file>.sql`,
put the new id in `[env.production.d1_databases]`, deploy.

## Shared context: the weekly copy (CTX-005)

`.github/workflows/context-backup.yml` runs every day and makes one copy a week,
`sm-hub-backups/context/<ISO year>-W<week>.json`: every entry of shared context in every state, every
earlier wording, and the id, slug and name of their orgs. Not in it: the notes tasks started with (they
belong to the task), email addresses and names of people (an entry keeps its author's id), and ideas.

- **Who can read a copy.** Whoever may sign in to the Cloudflare account, and a holder of the deploy
  token (docs/ops/hub.md). The bucket has no public address, and no route of the hub reads `context/`.
- **How long.** 56 days, then R2 deletes it, usually within a day: the bucket's lifecycle rule
  `shared-context`, which the workflow sets, and without which it makes no copy. So an entry deleted
  for good is gone from the last copy at most 8 weeks and a day after the deletion.
- **When it fails.** The run is red under Actions, and GitHub mails whoever last changed the
  workflow's schedule. The next day's run makes the missing copy. Every day's run also reads this week's
  copy back and restores it into an empty database in the runner's memory, row for row, so a copy
  that would not restore is a red run too. GitHub turns schedules off in a public repo after 60 days
  without any activity, and mails first; turn it on again under Actions, context-backup.

Restore. It only adds what is missing: an entry that is still there keeps its words.

```
wrangler r2 object get sm-hub-backups/context/2026-W53.json --remote --file copy.json
python3 ../../scripts/context_backup.py check copy.json      # restores it into a database in memory
python3 ../../scripts/context_backup.py list copy.json       # ids, dates and states, no words
python3 ../../scripts/context_backup.py sql copy.json --entry ctx_... > restore.sql
wrangler d1 execute DB --remote --env production --file restore.sql
```

Without `--entry` every entry the copy holds comes back, those that somebody deleted for good since
included, so name the ones to bring back, or delete those again afterwards. Into a new, empty database
(after `migrations apply`) the orgs come back with their id, slug and name; an author whose account is
not there becomes nobody. Delete `copy.json` and `restore.sql` when done.

Drill: Actions, context-backup, Run workflow, with `drill`. It restores the copy into a new D1 database,
compares every row and deletes that database. It only reads the live one.

## R2

- `sm-workspace-backups` is written by the Workspace DO (`BACKUPS`, prefix `backups/`). A workspace
  is restored with `restoreBackup(handle)` on the Workspace DO. Add a lifecycle rule (dashboard: R2,
  bucket, Settings, Object lifecycle rules) deleting `backups/` after 30 days.
- `sm-hub-blobs`: for a second copy, create a bucket and sync nightly with `rclone` over the R2 S3
  API using a read-only token. Without it an accidental delete cannot be undone.
- Never delete either bucket: R2 has no undelete.

## Durable Object data

DO SQLite storage has no Time Travel.

- Rebuildable: Machine presence and Flow timers come back from D1 and runner reconnects. A lost
  Thread event log is lost history, not lost accounts.
- Export: `POST /v1/backups` as an org owner copies every Thread log of the org into the
  `BACKUPS` bucket (`sm-hub-backups` in production), 25 threads a call; repeat
  `POST /v1/backups/{id}/continue` until `status` is `complete` (client-api.md §5.11). Nothing
  runs it by itself, and production had no such backup on 2026-12-30. Run it weekly per org, and
  before any release that touches the Thread DO or its storage:

  ```
  id=$(curl -fsS -X POST -H "Authorization: Bearer $OWNER_TOKEN" "$HUB_URL/v1/backups" | jq -r .backup.id)
  until [ "$(curl -fsS -H "Authorization: Bearer $OWNER_TOKEN" "$HUB_URL/v1/backups/$id" | jq -r .backup.status)" = complete ]; do
    curl -fsS -X POST -H "Authorization: Bearer $OWNER_TOKEN" "$HUB_URL/v1/backups/$id/continue" >/dev/null
  done
  ```

  Keep the token in the shell only. The Workspace DO exports through `backup(dir)` into
  `sm-workspace-backups`.
- Restore: `POST /v1/backups/{id}/restore` with `{"thread_id": "th_..."}` for one thread, or
  `{}` then `{"after": next_after}` until `next_after` is `null` for all of them. Only an empty
  thread is rebuilt (deleted, or lost with its storage); a thread with events is skipped as
  `exists`, never overwritten. The log comes back with the same `seq` numbers and states, the
  task row and `thread_hosts` row come back, and no push is sent for the replayed events. A run
  that was in progress at backup time comes back as running with no runner: cancel it. The
  thread's attachments are not in the backup.
- A thread that retention has pruned (client-api.md §5.13) is backed up from its event floor:
  the manifest entry's `floor` holds the floor seq, the states as of it and the validator's
  carry, and the restore rebuilds the log from there with the same floor. Events pruned before
  the backup are not in it.
- Restore into a new account or a rebuilt hub: copy the bucket's `dr/` prefix across first
  (`rclone` or `wrangler r2 object get/put`), restore D1 (above) so the `backups` row exists,
  then restore as above.
- Create the production bucket once before the first deploy that carries the binding:
  `wrangler r2 bucket create sm-hub-backups`, and add a lifecycle rule that deletes `dr/`
  objects after 90 days.
- A `deleted_classes` migration deletes that class's data for good. Never ship one without an
  export and an explicit decision in the PR.
- Recreating the Worker does not need DO data: `deploy-hub` recreates the bindings and DO ids
  reattach by name.

## Scenarios

| Scenario | Do |
| -------- | -- |
| Bad migration or corrupted D1 data | Time Travel restore to just before it; fix forward; re-deploy |
| Bad deploy | `wrangler rollback --env production` from `crates/hub`, or revert and re-run `deploy-hub`. D1 migrations are not rolled back, so write them backward compatible |
| API token leaked | Rotate it (dashboard: My Profile, API Tokens), update the repo secret `CLOUDFLARE_API_TOKEN` |
| `MASTER_KEY` lost | Per-org credentials in D1 are unreadable; orgs re-enter them. Keep it in the password manager |
| `MASTER_KEY` leaked | Rotate it with `MASTER_KEY_PREVIOUS`, then re-set every credential and revoke the old tokens (docs/ops/secrets.md) |
| Cloudflare outage | Wait; there is no second region. cloudflarestatus.com |

## Drill log

| Date | What | RPO measured | RTO measured |
| ---- | ---- | ------------ | ------------ |
| (none yet) | | | |
