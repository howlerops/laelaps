# Hub: Cloudflare resources

Status: **provisioned 2026-10-29** (M2-014) by the leader, after the user allowed the exact commands in `.claude/settings.json`. The leader's attempt to create these from the cloud
session was refused by the session's permission check (creating resources in a shared
Cloudflare account), so a human runs the commands below, or allows the leader to.

The Cloudflare account (Howlerops) already holds resources of other projects
(`laurabeckart-db`, buckets `slate-explorer`, `trigon-models`). Everything here is new and
prefixed `sm-hub`; nothing existing is touched.

## Resources

| Resource | Name            | Binding (crates/hub/wrangler.toml) | Command                                    |
| -------- | --------------- | ---------------------------------- | ------------------------------------------ |
| D1       | `sm-hub`        | `DB`                               | `wrangler d1 create sm-hub`                |
| R2       | `sm-hub-blobs`  | `BLOBS`                            | `wrangler r2 bucket create sm-hub-blobs`   |
| R2       | `sm-hub-backups` | `BACKUPS`                         | `wrangler r2 bucket create sm-hub-backups` |
| Queue    | `sm-hub-notify` | `NOTIFY` (producer + consumer)     | `wrangler queues create sm-hub-notify`     |
| Queue    | `sm-hub-a2a-push-in` | `A2A_PUSH` in crates/a2a-worker/wrangler.toml (producer + consumer, M2-006) | `wrangler queues create sm-hub-a2a-push-in` |
| Queue    | `sm-hub-a2a-push-out` | `A2A_PUSH_OUT` (producer, the Thread DO); consumer in crates/a2a-worker/wrangler.toml (M1A-008) | `wrangler queues create sm-hub-a2a-push-out` |

Run from `crates/hub/` with `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` set. Then put
the D1 `database_id` printed by `d1 create` into `wrangler.toml` under `[env.production]`
(the leader does this once the id is known: `wrangler d1 list --json`).

## Provisioned

| Resource | Name | Id / note |
| -------- | ---- | --------- |
| D1 | `sm-hub` | `database_id = "6b65194f-4317-471b-a718-f89d8fdcfbeb"` (region ENAM) |
| R2 | `sm-hub-blobs` | hub attachments, and the files of ideas under `orgs/<org>/ideas/` (`BLOBS` on the hub and on sm-hub-a2a); ideas stop at 5 GB, R2 stores 10 GB for free |
| R2 | `sm-workspace-backups` | Workspace DO backups (`workers/workspace`, `BACKUPS`) |
| R2 | `sm-hub-backups` | org backups of the thread logs under `dr/` (`BACKUPS`), and the weekly copies of shared context under `context/`, deleted after 56 days (`context-backup.yml`, [dr.md](dr.md)) |
| Queue | `sm-hub-notify` | push notifications (`NOTIFY` producer + consumer) |

The `[env.production]` section of `crates/hub/wrangler.toml` that binds these (bindings are not
inherited by Wrangler environments) is in place (M2-015).

## Deploy (M2-015)

`[env.production]` in `crates/hub/wrangler.toml` binds the resources above (Worker name
`sm-hub-production`). [`.github/workflows/deploy-hub.yml`](../../.github/workflows/deploy-hub.yml) runs on a
push to `main` (or `v2`) that touches the hub, the A2A, flows or edge Workers, `crates/flow/`,
`crates/protocol/`, `ui/`, `scripts/hub-assets.sh`, `Cargo.*` or the workflow, and on manual
dispatch: build cli and the hub (`wasm-release`), `wrangler d1 migrations apply DB --remote --env production`,
`wrangler deploy --env production`, then `GET /healthz` must be 200.

The static assets come from `scripts/hub-assets.sh`, which the `[build]` command runs: the nsh app
(`ui/`, `nsh package --target web`) at `/` and its service worker (`ui/sw.js`) at `/sw.js`
(M7-009b7; `/app/…` answers 308 to `/`). The workflow installs nsh and sets `SM_REQUIRE_UI=1`, so a
deploy without the packaged app fails. A local `wrangler dev` without nsh serves a placeholder at `/`.

Set in the repo's **`production` environment** (Settings, Environments, production), which only
`main` may use; names only here. Every job that reads them names that environment, so a
workflow pushed on another branch cannot read them. While a repository secret of the same name
still exists, a job uses the environment's copy when there is one and the repository's otherwise;
delete the repository copies once a deploy has worked with the environment's.

- Secrets: `CLOUDFLARE_API_TOKEN`, an account token "Laelaps CI" with Workers Admin (the image
  check makes and deletes a Worker), D1, Queues, Workers Containers and Workers R2 Storage edit on
  the account, and Workers Routes edit on the zone howlerops.com (the hub's custom domains);
  `CLOUDFLARE_ACCOUNT_ID`. Without them the job prints a notice and ends green, deploying nothing.
- `HUB_URL` (variable or secret): the hub's https origin, for the health check. Unset: the check is skipped.

Before the first hub deploy, the Workspace DO Worker must exist: the hub's `WORKSPACE` binding points
at the script `sm-workspace` (`workers/workspace`), and a deploy that references a missing script
fails. [`.github/workflows/deploy-workspace.yml`](../../.github/workflows/deploy-workspace.yml)
(M2-015c) deploys it. On every run it builds the musl `sm`, writes its sha256 into the image's
`build_vars`, and runs `wrangler deploy --dry-run --env production`, which builds the workspace image
(`images/workspace`, M0-008c) with Docker. On a push to `main` that touches `workers/workspace/`, when
`workspace-image.yml` dispatches it after pushing an image (a change to `images/workspace/`,
`crates/runner/`, `crates/protocol/` or `Cargo.*`; see "Workspace image versions" below), or on
manual dispatch, it then runs
`wrangler deploy --env production` (Worker `sm-workspace`, its container as a Durable Object-managed
image `workspace`) with the same `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`; without them it
prints a notice and ends green. The token also needs Containers edit, and the account needs the R2
bucket `sm-workspace-backups` and Workers Paid (Containers). Run it once (manual dispatch) before the
first `deploy-hub`; later code changes on `main` redeploy it.

The Flow DO Worker (`crates/flows-worker`, M5C-002) is deployed by the same workflow, just before the
hub: `wrangler deploy --env production` in `crates/flows-worker` (Worker `sm-hub-flows-production`, no
secrets). Since M5C-003b it binds the A2A Worker (`A2A`, service `sm-hub-a2a-production`) to run
flows' agent steps, and a binding to a Worker that does not exist yet fails a deploy. So on the
first deploy, when `sm-hub-a2a-production` is missing, the workflow deploys the Flow DO Worker
`--env bootstrap` (the same Worker without `A2A`) first and `--env production` again after the A2A
Worker exists; until then a first deploy's agent steps fail. The hub's `FLOW` binding names its `Flow` class by `script_name`. It is a
Worker of its own so the flow engine (YAML, CEL, the step state machine, about 520 KiB gzip'd) stays
out of the hub's bundle, which the tracer holds under 1 MiB gzip'd; the tracer checks the Flow DO
Worker's bundle against the same budget.

The A2A Worker (`crates/a2a-worker`, M2-004a, Worker `sm-hub-a2a-production`, no public URL)
serves the A2A routes (client-api.md §5.15); the hub forwards them through its `A2A` service
binding and hands their redirects back unfollowed. (It served the GitHub sign-in from M2-004b until
the email sign-in replaced it.) It shares the hub's D1 database and reaches the hub's Thread DOs by
`script_name`, so the two Workers bind each other. The workflow checks whether
`sm-hub-a2a-production` exists; on the first deploy it deploys `--env bootstrap` (the same Worker
without the `THREAD` binding) before the hub, and after the hub it deploys `--env production`.
Until that last step a first deploy's A2A calls that need a thread fail; later deploys skip the
bootstrap. The tracer checks its bundle against the same budget. Since M5C-012 it also binds the Flow DO
(`FLOW`, `script_name` `sm-hub-flows-production`, in every env including `bootstrap`) to run flows
published as A2A agents; the workflow deploys the Flow DO Worker first, so the binding resolves.
Since M2B-018 it also binds the hub's Machine DOs (`MACHINE`, `script_name` `sm-hub-production`,
like `THREAD` left out of `bootstrap`) to reach agents on a runner's own network through its tunnel
(`laelaps relay add`, tunnel.md §3.9); until the last step of a first deploy those relayed agents fail too.

**Recordings into text (TALK-003).** The A2A Worker sends recordings to the reader (`services/talks`), a
server of its own on Fly.io, and its cron (every minute) asks again for one the reader has gone quiet about.
It is on while `TALKS_URL` and `HUB_PUBLIC_URL` are in `[env.production.vars]` of
`crates/a2a-worker/wrangler.toml` and the secret `TALKS_KEY` is there, the same value the reader has; the
workflow `talks-deploy` sets both ([deploy/fly/talks](../../deploy/fly/talks/README.md)). Without them the app
says that recordings can't be turned into text yet.

The agent registry (client-api.md §5.16, M2-004) also runs there. It is the only part of the hub
that fetches URLs an admin gives: outside agents' cards and key sets, after asking
`cloudflare-dns.com` (DNS-over-HTTPS) where each name points. Nothing to configure.

## Workspace image versions (M4-001, M4-001c, M4-001e, M4-001f)

How a new version of the workspace image becomes startable:

1. **Push to `main`.** A change to `images/workspace/`, `crates/runner/`, `crates/protocol/` or
   `Cargo.*` runs [`workspace-image.yml`](../../.github/workflows/workspace-image.yml): it builds
   the image, keeps its SPDX SBOM as the artifact `workspace-image-sbom`, and pushes
   `sm-workspace:<commit sha>` to the Cloudflare registry.
2. **Automatic deploy.** After the push it dispatches `deploy-workspace.yml` on `main` (its job
   `deploy`, the only one with `actions: write`). Before `wrangler deploy` that workflow runs
   `workers/workspace/scripts/collect-image-digests.sh`: for the last `RECENT_IMAGE_COMMITS`
   (10, a workflow env) first-parent commits of the deployed head it keeps those whose
   `sm-workspace:<sha>` is in the registry (`wrangler containers images list`), reads each digest
   with `crane digest` (crane pinned by version and sha256, logged in with 5-minute pull
   credentials that are masked and never printed), adds the pinned digests in the repo variable
   `WORKSPACE_IMAGE_DIGESTS` first, dedupes, keeps at most 90, and hands the list to
   `add-image-digests.sh` (the log shows each tag and digest). If the registry cannot be read it
   warns and deploys with the pinned digests and the Worker's own image `workspace` only. The
   container runtime starts only images deployed this way (docs/spikes/sandbox-lifecycle.md,
   "Image references"), so this is what makes the recent images startable.
   `deploy-workspace.yml`'s own push trigger covers only `workers/workspace/` and the workflow
   file: if it also fired on the image's paths it would deploy before the new image was in the
   registry. Both kinds of run share the concurrency group `deploy-workspace-refs/heads/main`, are
   never cancelled half way, and deploy the head of `main` (so a later run never rolls the Worker
   back); a dispatched run that waits replaces a waiting push run.
3. **Registered by CI** (M4-001e). Right after the push, the "Register the version in the hub"
   step runs `workers/workspace/scripts/register-image-ci.sh <sha> images/workspace/sbom.spdx.json`:
   it reads the digest (pull credentials and the pinned crane, as above), uploads the SBOM to R2
   at `sm-workspace-backups/sboms/<tag>.spdx.json` (the repo variable `SM_SBOM_BUCKET` overrides
   the bucket), and records the version for **every org** in the hub's D1 with
   `INSERT OR IGNORE INTO image_versions (org_id, tag, digest, sbom_r2_key) SELECT id, ... FROM
   orgs`, plus an `image.register` audit row per org that did not have it (actor: none, detail
   `by: "workspace-image"`). The tag is `YYYY.MM.DD-<sha12>` (UTC, the day of the step), as
   `register-image.sh` makes it. It **never touches `is_default`**, and it needs no hub session:
   only `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID`, which must allow R2 object writes on
   the bucket and D1 writes on `sm-hub` (the same token deploy-hub uses for migrations).
   `wrangler d1 execute` has no bind parameters, so the SQL is built only from the tag, the digest
   and the key after each matched a fixed pattern (`^[0-9]{4}\.[0-9]{2}\.[0-9]{2}-[0-9a-f]{12}$`,
   `^sha256:[0-9a-f]{64}$`, `sboms/<tag>.spdx.json`). **Fail safe**: any error is a warning and the
   push still counts; a tag already registered with another digest (a re-run that rebuilt the same
   commit) keeps its first digest and the step warns. `workers/workspace/scripts/
   test-register-image-ci.sh` tests it with fakes and the real schema in SQLite (run by both
   workflows). Unlike `POST /v1/images`, it does not make an org's first version its default, and
   does not enforce the 1,000-versions-per-org cap.
4. **Made the default by itself** (M4-001f). When a deploy-workspace run on `main` succeeds,
   [`promote-image.yml`](../../.github/workflows/promote-image.yml) picks the newest registered
   version (`workers/workspace/scripts/promote-image.sh pick`). If it is not yet every org's
   default and has not failed a check before, it checks it in a throwaway preview workspace
   (sandbox-spike `image-check`: the workspace starts, `sm`, `teumi` and `claude` run, curl and
   Teumi reach api.anthropic.com with a placeholder key) and then makes it the default for every
   org in one statement with an `image.default` audit row (`by: "promote-image"`). A failed check
   records `image.check_failed` and leaves the default alone; that version is not checked again
   unless a hand run names it. **The way back:** run promote-image by hand (Actions, Run
   workflow) with `tag` set to an earlier version and `check` off. Running workspaces keep their
   image either way. `test-promote-image.sh` tests the SQL against the real schema in SQLite.
5. **Make it the default, in the app.** Settings > Organization > **Workspace image** (owners and
   admins) shows the default tag and, when a newer version is registered (`GET /v1/images`,
   newest first), **Make newest the default** (`POST /v1/images/{tag}/default`). New workspaces
   start it; running ones keep theirs. It can start once the deploy-workspace run that the push
   dispatched has finished (a few minutes): the image map holds the last 10 main commits' images
   and every org's default.

**Manual fallback, from your Mac**: for a run whose registration warned, or to set the default from
a terminal:

   ```sh
   scripts/register-image.sh            # the latest main commit with a successful image run
   scripts/register-image.sh <sha>      # a given commit
   scripts/register-image.sh <sha> --default   # and make it the org default (new workspaces)
   scripts/register-image.sh --dry-run  # stop after `cli image release --check`
   ```

   It finds the run, downloads the SBOM, reads the digest (wrangler pull credentials and crane, as
   above), writes `release.json` with the tag `YYYY.MM.DD-<sha12>` (the run's date), checks it, and
   runs `cli image release`, which uploads the SBOM to R2 and calls `POST /v1/images`; with
   `--default` it then calls `POST /v1/images/{tag}/default`. The hub session is the one
   `laelaps ui login` keeps in the macOS Keychain (or `SM_SESSION_TOKEN` and `HUB_URL`), an org owner or
   admin; it is only in the environment of the `cli image release` process and in curl's stdin.
   Needs `gh`, `jq`, `crane`, `cargo` and wrangler signed in to the account (`npm ci` in
   `workers/workspace` if it is missing). Registering again is harmless (200, already registered).

Every org's default stays startable however old (deploy-workspace reads the defaults from D1,
M4-001d), so there is nothing to pin for it. A version older than the last 10 main commits that
is not a default stays startable only while its digest is in `WORKSPACE_IMAGE_DIGESTS`
(space-separated): only for a non-default version that workspaces still run. Check a version with
`IMAGE=<tag> scripts/live-hub-check.sh`.

## Hostname and email sign-in

The hub's address is **`https://laelaps.howlerops.com`** (UX-006b). `hub.howlerops.com` still
works: both are Workers Custom Domains declared in `[env.production]` (`routes`, one
`{ pattern = …, custom_domain = true }` each), and the deploy makes their DNS records and
certificates on the `howlerops.com` zone, which must be on the same Cloudflare account.
`workers_dev = true` keeps the `*.workers.dev` URL answering, so `HUB_URL` (the health check) can
stay as it is or move to `https://laelaps.howlerops.com`. Every hostname answers every route (the
app, `/v1/...`, the WebSocket subscribe and the machine tunnel), so machines paired and CLIs signed
in with `https://hub.howlerops.com` keep working with nothing to change.

`HUB_PUBLIC_URL` (`https://laelaps.howlerops.com`) is the canonical origin: the sign-in mail's link
and the `/device?user_code=…` page `laelaps login` names use it whichever hostname the request came
in on, so a sign-in started on the old address finishes on the new one, and a machine paired with
`--hub https://hub.howlerops.com` is approved where you are signed in. The A2A agent cards use it
too.

CORS is unchanged: the app is served by the hub itself (same origin, whichever hostname), and the
hub sends CORS headers only to loopback pages with dev fixtures on (`crates/hub/src/cors.rs`).
Nothing in the hub compares the request's host with `HUB_PUBLIC_URL`. The UI profile's JSON
Schemas keep their `$id`s under `https://hub.howlerops.com/v1/ui/schema/`: an `$id` is a name, not
a fetch, and changing it would invalidate every saved `$schema` line.

What changes for people when the new address goes live (once, after the deploy):

- **Sign in again on `https://laelaps.howlerops.com`.** The web page keeps its session in the
  browser's storage for its origin, so a session on `hub.howlerops.com` is not seen on the new
  address. The old address keeps its session until it expires (7 days).
- **Turn notifications on again on the new address** (Settings). The service worker and Web Push
  subscriptions belong to an origin; the old address's subscription keeps delivering until its
  session ends or you turn it off there. An installed web app (PWA) is tied to its origin too:
  install it again from the new address.
- **Nothing to do for machines or the CLI.** `laelaps login` and `laelaps ui login` store the hub
  URL they were given and keep using it. `laelaps rc --hub <url>` compares URLs as written, so pass
  the one the machine was paired with (or pair it again with the new one).

The old address does not redirect. Its `/` and `/signin` are served from the static assets without
running the Worker (`run_worker_first` excludes them), so a Worker redirect would put the Worker in
front of every page load on every hostname. If you want browsers on the old address moved, add a
zone Redirect Rule (Rules, Redirect Rules, on `howlerops.com`): when `http.host eq
"hub.howlerops.com" and http.request.uri.path in {"/" "/signin"}`, a 308 to
`concat("https://laelaps.howlerops.com", http.request.uri.path)` with the query string kept. A
browser keeps the `#token=…` fragment across the redirect. Leave `/v1/...`, `/device` and the
tunnel alone.

Sign-in for the app and the web page is one thing only: an email magic link to one allowed address
(`crates/hub/src/auth/email.rs`, client-api.md §5.7). `POST /v1/auth/email/start {email}` answers the
same `202` for every address, and only for the address in the secret `SIGNIN_EMAIL` (trimmed,
case-insensitive) mails `https://laelaps.howlerops.com/signin#token=…` (from `HUB_PUBLIC_URL`). The link
works once, for 15 minutes; the app trades it for a session (`POST /v1/auth/email/redeem`). On a hub
nobody has bootstrapped, the first sign-in makes the org (`Howlerops`) and its owner with that
address; on a hub bootstrapped without `user_email`, it gives the sole owner the address. Machines
still pair with device codes (`laelaps login`), approved from the signed-in app (Machines, Approve a
computer, or the `/device?user_code=…` page `laelaps login` names). The app never approves a code from
a link alone: the person types the code their computer shows, and before Approve sees when the
request was made and from which IP and country (`POST /v1/devices/lookup`, member; the pairing
keeps `CF-Connecting-IP` and `CF-IPCountry`, migration 0035).

Who a redeemed link signs in, exactly:

1. the user whose `users.email` equals `SIGNIN_EMAIL` (trimmed, case-insensitive), in the org where
   their role is highest; else
2. on a hub nobody has bootstrapped yet: a new org `Howlerops` and its owner with that address
   (this takes the one-time bootstrap claim); else
3. the sole owner of the hub, when that owner has no email yet: the address is attached to them;
4. otherwise nobody: `403 forbidden`.

`POST /v1/auth/bootstrap` (`BOOTSTRAP_OWNER_TOKEN`) is not a fallback once the hub is set up: it
works only on a hub nobody has bootstrapped (or signed in to) yet, and answers `409` after. There
is no repair endpoint. So before you change `SIGNIN_EMAIL` on a running hub, check that the new
address will match someone, or nobody will be able to sign in. From `crates/hub`, with the new
address in place of `new@example.com` (read-only):

```
wrangler d1 execute DB --remote --env production --command "SELECT u.id, u.email, m.org_id, m.role FROM users u JOIN members m ON m.user_id = u.id WHERE lower(trim(u.email)) = lower(trim('new@example.com')) OR (m.role = 'owner' AND (u.email IS NULL OR trim(u.email) = ''))"
```

A row with the new address means rule 1 signs that user in. Otherwise you need exactly one owner
row with an empty email (rule 3); if every owner already has another address, update that user's
email to the new one first (`UPDATE users SET email = … WHERE id = …`), then change the secret.

The mail goes out through Cloudflare Email Sending: the `send_email` binding `EMAIL` (no
`allowed_destination_addresses`, so the address stays out of this public repo), from
`Laelaps <laelaps@howlerops.com>` (`FROM_NAME` and `FROM_ADDRESS` in `auth/email.rs`). Sending is
enabled on `howlerops.com` with SPF, DKIM and DMARC, so any address there can send.
A failed send is logged (without the address or the link) and the answer is still `202`. Locally,
`wrangler dev` writes the mail to a file instead of sending it, and with `DEV_FIXTURES=1` the start
answer also carries the link (never in production).

Rate limits: 5 starts a minute and 20 an hour per `CF-Connecting-IP` (an IPv6 address counts by
its /64; D1 windows in `device_attempts`, checked and counted in one statement; `429` with
`Retry-After`). For the allowed address, at most one mail per 90 seconds and 40 an hour (one
conditional insert into `email_signin_tokens`); a start inside the cooldown still answers `202`
and sends nothing. Each new link ends the earlier unused ones, so only the newest mail works. Someone
who knows the address can make it receive a link every 90 seconds, but cannot keep its owner from
getting a working one. The token write and the mail happen after the answer (`waitUntil`), so the
answer takes the same time for every address. Expired tokens are purged by the hourly cron.

Removed with it: GitHub sign-in (`/v1/auth/github/authorize`, `/v1/auth/github/token`,
`/auth/github/callback`; the A2A Worker's `GITHUB_CLIENT_ID`, `GITHUB_CLIENT_SECRET`,
`GITHUB_API_BASE` and `BOOTSTRAP_OWNER_GITHUB_LOGIN` are no longer read and can be deleted), the
browser device-code sign-in (`/v1/auth/device/code`, `/approve`, `/token`) and the sign-in links
`laelaps rc` printed (`/v1/devices/signin-links`, `/v1/auth/links/redeem`; `laelaps rc` now prints the hub's
address). Their D1 tables (`signin_links`, `browser_pairings` from 0011, `oauth_requests` and
`oauth_codes` from 0014) are left in place, unused; no migration drops them. An invite
(`POST /v1/invites`) is accepted by signing in with the GitHub account it names, through the GitHub
App (client-api.md §5.9).

UI profiles (`laelaps ui push`, client-api.md §5.17, migration 0036 `ui_profiles`): one row per user,
at most 256 KB, checked before it is stored; they need no secret. The routes run in the A2A
Worker (`sm-hub-a2a`), which the hub forwards them to, so a hub deploy without the A2A Worker
answers them `502 a2a_unavailable`. Pushes and checks have their own rate limit binding on the
hub, `RATE_LIMIT_UI_PROFILE` (namespace 1004, 30 per 60 s, in `crates/hub/wrangler.toml` for both
environments). The schemas are static files at
`/v1/ui/schema/<file>.json` (`scripts/hub-assets.sh` copies `ui/schema/*.json`; `run_worker_first`
excludes that path). Someone whose profile makes the app unusable opens the
web app with `?safe` and resets it, or runs `laelaps ui reset`; from `crates/hub` an operator can do the
same for a user id (`wrangler d1 execute DB --remote --env production --command "DELETE FROM
ui_profiles WHERE user_id = '…'"`), which sends that person's apps back to the defaults.

Ideas (client-api.md §5.21, migrations 0053 to 0057 and 0060): on while `IDEAS = "1"` in
`[env.production.vars]` of `crates/a2a-worker/wrangler.toml`. With `"0"`, deployed, every `/v1/ideas`
route is a `404` and the app shows nothing of them. Turning it off hides the ideas and keeps them.
A person deletes the words of one version, or a whole idea, with the `DELETE` routes; the row stays with
who did it and when, and the table refuses any other change (triggers `idea_versions_only_wiped` and
`idea_versions_no_delete`). D1 Time Travel can still bring deleted words back for 30 days (7 on
the free plan), and an export somebody made by hand ([dr.md](dr.md)) for as long as it is kept. A restore from either
undoes the deletion, so delete them again after one.

**Writing together (IDEA-044).** The Worker `laelaps-page` (`crates/page-worker`, no public URL) has the room
of each idea's page, a Durable Object with SQLite storage. `deploy-hub.yml` deploys it before the A2A Worker
and the hub, which bind it as `PAGE`. It binds the hub's D1 and has no secret. To turn it off, take the
`PAGE` binding out of `crates/hub/wrangler.toml` and `crates/a2a-worker/wrangler.toml` and deploy: the page is
then written by one person at a time, and nothing is lost, since every version is in D1. Rooms hold only what
isn't saved yet, for five minutes at most while somebody types. It costs Durable Object requests (20 messages
count as one) and time while messages come in; an open page that nobody types on sleeps.

Sketches (IDEA-026) open on the Worker `laelaps-sketch` (`crates/sketch-worker`), deployed after the
A2A Worker by `deploy-hub.yml`. A sketch is a page an agent wrote, so it is served from an address of
its own, `https://laelaps-sketch.jacobbeck-dev.workers.dev`: never put a route of the app's domain on
it, and never loosen its sandbox, since the hub answers on the same workers.dev account. The address is `SKETCH_URL` in `[env.production.vars]` of
`crates/a2a-worker/wrangler.toml`; without it no link can be turned on. The Worker has no database and no
secret: it asks the A2A Worker for the one page a link opens, on every visit. Its one cookie is for one
sketch and one signed-in person (IDEA-043), and closes when they sign out; `DELETE FROM sketch_passes`
closes them all. To close every link at once, deploy with `IDEAS = "0"`, or from `crates/hub` run `wrangler d1 execute DB --remote
--env production --command "UPDATE idea_sketches SET link = NULL, link_by = NULL, link_at_ms = NULL
WHERE link IS NOT NULL"`.

Apps (APP-003, client-api.md §5.22, migration 0074): what a cloud task built, for people to try before
anything goes live. The Worker `laelaps-desk-production` (`crates/desk-worker`, no public URL) keeps the
copies: rows in `app_views`, files in the bucket `sm-hub-blobs` under `apps/`. The Worker `laelaps-app`
(`crates/app-worker`) opens them on an address of its own,
`https://laelaps-app.jacobbeck-dev.workers.dev`: like the sketches', never put a route of the app's domain
on it, and never loosen its sandbox. `deploy-hub.yml` deploys the desk before the hub, which binds it, and
the app Worker last. The address is `APP_URL` in `[env.production.vars]` of
`crates/desk-worker/wrangler.toml`; without it no task has the tool and nothing opens. To close every open
app at once, from `crates/hub` run `wrangler d1 execute DB --remote --env production --command "DELETE FROM
app_passes"`.

An app's own server (APP-008, migration 0081) runs in the app Worker too, in a Durable Object `AppServer` for
each version that was opened, with the app's code in a Worker that the binding `LOADER` (Cloudflare's Worker
Loader, "Dynamic Workers") makes for it: no network, no bindings, no keys. Never give it any. It needs the
paid Workers plan, which the Containers need as well; 1,000 of these Workers a month are part of it, and each
one more is $0.002 for each day it was used. What such an app keeps is deleted by an alarm a week after its
last use. Switching it off: take `server` out of the tool in `crates/hub/src/apps/tools.rs`. To take the whole
of it out again, a plain revert is refused by Cloudflare, since the class has objects: revert it with a second
`[[migrations]]` that has `deleted_classes = ["AppServer"]`, which deletes what previews kept.

Going live (APP-004, migration 0075): off until the desk Worker has the two secrets below. They are of a
**Cloudflare account that has these apps and nothing else**: a token that may make a Worker may change every
Worker of its account, so never use the one Laelaps is in. No agent and no cloud computer can read them; the
desk alone calls Cloudflare, on a person's press.

1. Cloudflare dashboard → **Accounts** → **Create Account**: a second free account under the same sign-in.
2. In it, open **Workers & Pages** once: pick its `workers.dev` name (it is in every app's address), and copy
   the **Account ID**.
3. **Manage account** → **Settings** → **Account API tokens** → **Create token** → **Start from scratch**, scope
   **Entire Account**, **Workers**: **Admin** (making a Worker needs it), nothing else.
4. In the account Laelaps is in: **Workers & Pages** → `laelaps-desk-production` → **Settings** → **Variables and
   Secrets** → **Add**, type **Secret**, for both, then **Deploy**: `APPS_CLOUDFLARE_ACCOUNT_ID` and
   `APPS_CLOUDFLARE_API_TOKEN`. Or, from `crates/desk-worker`, `wrangler secret put <name> --env production`.

Who can open a live app (APP-009 and APP-010, migrations 0084 and 0085). An app of files alone is one Worker without code; whether
strangers get in is Cloudflare's to say. An app with a server keeps what people save, and goes live only behind
**Cloudflare Access**, which is set up once, in the apps' account. After step 7 nobody has to go there again:

1. **Zero Trust**: pick a team name and the **Free** plan (50 people, $0; it asks for a payment method).
2. **Integrations** → **Identity providers** → **Add an identity provider** → **One-time PIN**.
3. **Access controls** → **Policies** → **Add a policy**: action **Allow**, include **Emails**, your own
   address. Nothing else in it: from step 7 on Laelaps writes the list.
4. For each app that is open to everyone: **Access controls** → **Applications** → **Create new application** →
   **Self-hosted**, the app's Worker, with one policy of action **Bypass** that includes **Everyone** and nothing else. Name the
   application after the app and end it with `, open to everyone`: by that Laelaps knows a rule it may take away. Before step 5,
   or the app shuts.
5. **Workers & Pages** → **Cloudflare Access** → **All traffic**, with the policy of step 3.
6. **Access controls** → **Applications** → **All Workers** → **Additional settings** → **Cookie settings**: see that
   **HTTP Only** is on, as it was when we set this up. With it off, the script of an app's page can read the sign-in
   of whoever opened it, which counts for every app behind step 5.
7. So that Laelaps keeps the list and opens and shuts apps itself (APP-010): **Manage account** → **Account API
   tokens** → the token Laelaps has → **Edit** → the pencil of its policy → search for `Access` → in the row
   **Access** ("applications and policies"), tick **Revoke** and **Edit** → **Review token**, and save. Its value stays as it is, so nothing is
   pasted anywhere. It can then change who gets into every app of that account, and nothing outside it.
   Laelaps takes the list over within some minutes, when everybody on it is a member here; if somebody isn't, Members says so and nothing changes.

From step 5 on a new app is shut from its first second. From step 7 on the list is the members of this
Laelaps (Members → "Who can open your live apps"), made anew at Cloudflare at each change and looked at every hour: **what is
changed in that policy by hand is written over**. Opening an app is a press in its card, which makes the
application of step 4. Any other application for an app, by its Worker or its address, is left alone, and Laelaps then refuses
to open or shut that app until it is gone. When somebody is taken off, `revoke_tokens` of **All Workers** ends everybody's sign-in, and the others sign in
again. To take step 7 back, untick both: the list and the doors stay as they are, Members says that Cloudflare refuses,
they are set by hand again, and apps go live as before step 7.

Taking APP-010 itself back: revert it. Nothing at Cloudflare changes by that. The list keeps the addresses it has, each app
that was open stays open by its application ("…, open to everyone") and every other one stays shut; from then on both are changed there by
hand, also when somebody leaves. What 0085 added to the database stays and is read by nobody. Then untick step 7.

The app `name` with a server has two
Workers: `name`, our front (`crates/hub/src/apps/worker/front.js`), and `laelaps-server-name`, its code and its one
object, which never gets an address. `laelaps-door` has nothing: Laelaps looks at its address to see that strangers
are kept out. The front checks the sign-in itself, for the team and the audience it was sent out with: when step 5 is undone, such an app
answers `403` to all; when it is set up anew, its audience is another, and the app's newest version has to be
put live again. Never put a route, a bypass or a second binding on `laelaps-server-…`.

The server's network: the free plan has nothing like the Worker Loader of the previews, so a module of ours
(`sealed.js`) takes `fetch`, sockets and the rest from the code before it runs. That stops an app that calls out
by mistake or on somebody's word, and is no wall against code written to get past it. What its page may reach is fenced by the browser.
The server isn't told who asks; the page can find out, since Cloudflare answers it at `/cdn-cgi/access/get-identity`.
What an app saved is deleted in Settings, under "Apps on the internet", once the app is off: that deletes its
`laelaps-server-…` Worker, and the app's next version makes it anew. To take all of
this out again, revert it: apps that are live stay as they are, shut and with their data, and are taken off in the dashboard.
On the free plan an app's server has 100,000 requests a day with all others, 10 ms of work for each, and 5 GB for all stores.

On the free plan its files cost nothing to serve, an account has
100 Workers, and an undo reaches the 100 newest versions. To switch going live off, delete the token's
secret: what is live stays, and is taken off in that account's dashboard.

Then set the secrets below. Recovery: [dr.md](dr.md). Alerts: [alerts.md](alerts.md).

## Secrets (after the first deploy, M2-014a)

Worker secrets need the Worker to exist, and the hub is deployed by CI (M2-015). After the
first deploy:

```
wrangler secret put MASTER_KEY --env production            # 32 random bytes, base64; envelope key for per-org credentials in D1
wrangler secret put BOOTSTRAP_OWNER_TOKEN --env production # you choose it; used once to claim the owner account
wrangler secret put VAPID_PRIVATE_KEY --env production     # Web Push; base64url 32-byte P-256 scalar; the hub derives the public key (M2-011b)
wrangler secret put ATTACHMENT_SIGNING_KEY --env production # 32 random bytes, hex; HMAC key for signed attachment URLs (crates/hub/src/attachments)
wrangler secret put FLEET_TOKEN_KEY --env production       # 32 random bytes, hex; key for fleet tokens (crates/hub/src/fleet)
wrangler secret put SIGNIN_EMAIL --env production          # the one email address that may sign in (you@example.com); never in the repo
```

Generate them without printing the values, for example:

```
openssl rand -hex 32 | wrangler secret put ATTACHMENT_SIGNING_KEY --env production
openssl rand -hex 32 | wrangler secret put FLEET_TOKEN_KEY --env production
openssl ecparam -name prime256v1 -genkey -noout | openssl ec -outform DER 2>/dev/null | tail -c +8 | head -c 32 \
  | base64 | tr '+/' '-_' | tr -d '=\n' | wrangler secret put VAPID_PRIVATE_KEY --env production
```

Without `ATTACHMENT_SIGNING_KEY` the attachment routes fail closed; without `VAPID_PRIVATE_KEY` no
pushes are sent; without `SIGNIN_EMAIL` the email sign-in answers `503 not_configured` and only the
bootstrap can make a session.

`HUB_PUBLIC_URL` is a plain var in `[env.production.vars]` (`https://laelaps.howlerops.com`), in both
`crates/hub/wrangler.toml` and `crates/a2a-worker/wrangler.toml`. `SIGNIN_EMAIL` is read with
`env.var()`, which returns secrets too; do not also add it as a var (a var and a secret with the
same name clash on deploy).

Generate the master key with `openssl rand -base64 32`. Never paste any of these into chat,
a commit, a log or the ledger.

The master key can come from a Secrets Store binding instead (`MASTER_KEY_STORE`, commented in
`wrangler.toml`). Rotating it, and the per-credential rotation, are in docs/ops/secrets.md.
