# How it works

This page explains how Laelaps works today, one part at a time. Each section links to the
spec or runbook that has the details. For a short overview and the repository layout, see the
[root README](../README.md).

## Auth

There are three kinds of credentials: a sign-in link, a user session and a machine credential.

Our hub is at `https://laelaps.howlerops.com`; `https://hub.howlerops.com` is the same hub and
still answers every route. The hub's canonical origin (`HUB_PUBLIC_URL`) is the new address, so
the sign-in link and the `laelaps login` approval page always point there. The web page's session
and its notifications belong to the address it was opened on: on the new address, sign in and turn
notifications on again ([ops/hub.md](ops/hub.md), "Hostname and email sign-in").

**Signing in by email link** ([client-api.md §5.7](specs/client-api.md)). One of the two ways
a person signs in; GitHub is the other (below).

- One address may sign in: the hub's secret `SIGNIN_EMAIL`. The operator sets it.
- `POST /v1/auth/email/start` returns the same `202` for every address. Only for the allowed
  address does the hub mail `<hub URL>/signin#token=…`. The token is in the URL fragment, so
  browsers do not send it to the server.
- The link works once, for 15 minutes. Each new link cancels earlier unused ones. Starts and
  mails are rate-limited.
- The app trades the token for a session with `POST /v1/auth/email/redeem`. The session lasts
  7 days.
- On a hub that has not been set up yet, the first sign-in creates the org and its owner. If
  no user matches the address, the answer is `403`. Before you change `SIGNIN_EMAIL`, read
  [ops/hub.md](ops/hub.md), "Hostname and email sign-in".

**Signing in with GitHub** ([client-api.md §5.7a](specs/client-api.md), M2-003i). "Continue with
GitHub" on the hub's own page, through the Laelaps GitHub App's user sign-in (OAuth with PKCE).

- It is on when the A2A Worker has `GITHUB_APP_CLIENT_ID` and `GITHUB_APP_CLIENT_SECRET`
  ([ops/github-app.md](ops/github-app.md), "Sign in with GitHub"); `GET /v1/auth/options` tells
  the app whether to show the button.
- A member signs in when their GitHub account is linked to them, by GitHub's numeric account id.
- The owner's first GitHub sign-in links their account: GitHub's verified primary email must be
  `SIGNIN_EMAIL`. On an empty hub that makes the org and owner, as the first email sign-in does.
- A signed-in member can link GitHub in Settings. Anyone else is refused and nothing is created.
- The session is the same as an email sign-in's (7 days).

**User sessions.** The web page stores its session in the browser. `laelaps ui login` gets a
session the same way (you paste the mailed link). It keeps the session in the macOS Keychain or
in `~/.config/laelaps/session.json` (mode 0600). `laelaps ui push`/`pull` and the scripts in
[Image versions](#image-versions) use this session. Scripts and CI can pass
`SM_SESSION_TOKEN` instead.

**Machine credentials and pairing.** `laelaps login --hub <hub URL>` pairs a machine with a device
code:

1. `sm` shows a user code, a URL (`/device?user_code=…` on the hub's canonical address) and a
   QR code.
2. A signed-in member opens Machines, chooses Add a computer and types the code. A link
   alone never approves a code.
3. Before Approve, the app shows when the request was made and from which IP and country
   (`POST /v1/devices/lookup`).
4. `sm` receives a machine credential once. It asks "Join org X approved by Y?" (`--yes`
   skips the question) and stores the credential in the Keychain or a 0600 file.

The machine credential is only sent in the tunnel's `Authorization` header. The hub does not
accept it on user routes such as the UI profile. `laelaps logout` revokes the machine.

## The app

One nsh app (`ui/`, TSX) runs on three hosts:

- the hub's web page at `/`, with a service worker for offline use and Web Push;
- the terminal, through `laelaps ui`, for example in a Herdr pane;
- a desktop window, through `laelaps ui --target macos|linux|windows|gpui`.

It shows what Herdr does not: the inbox across machines, sessions and their transcripts,
approvals, machines (including Add a computer), members and settings.

**The standard.** [ux/standard.md](ux/standard.md) defines the look: tokens, the status
vocabulary, the layouts and the components. The built-in theme is `ui/theme.json`, and the
built-in layout, settings and keys are in `ui/config/defaults.ts`.

**Customization layers** ([ux/standard.md §11](ux/standard.md),
[ux/customizing.md](ux/customizing.md)). Your changes are plain files in
`~/.config/laelaps/ui`. `laelaps ui init` writes them, together with an `AGENTS.md` for your
coding agent. They are read over the defaults, one layer at a time:

1. settings
2. theme
3. layout
4. keys and commands

A layer that fails its checks is skipped with a toast, and the other layers still apply.
`laelaps ui check` runs the hub's own check, which covers the schemas, a contrast floor, a visible
Needs you and secret-looking strings.

**Profile sync** ([client-api.md §5.17](specs/client-api.md)). `laelaps ui push` uploads the
declarative files as one JSON document per user, at most 256 KB. The A2A Worker serves
`/v1/ui/profile`, and the hub forwards those routes to it. The web page and phones fetch the
profile:

- after sign-in;
- when the app comes back to the front;
- every 5 minutes while it is in front.

They send `If-None-Match`, so the answer is a `304` while nothing has changed. The last good
copy is cached and applied at the next launch.

**Local folder.** The terminal and desktop hosts read the folder directly. They poll it every
1.5 s and apply changes on save. They use the hub's copy only when there is no folder.

**Safe mode.** `laelaps ui --safe`, or `?safe` on the web page, starts the app with the built-in
theme and layout and no mods. To undo a change, use one of these:

- `laelaps ui reset [<file>]` puts files back to their defaults;
- `laelaps ui reset --remote` deletes the synced copy;
- Settings has Reset to defaults.

**Mods are local only.** A mod is a JavaScript file at `mods/<slot>/<name>.js`. There are five
slots: row badge, header actions, footer line, home section and palette entries.

- Each mod runs in its own QuickJS sandbox (`ui/ext/sm-mods` over `crates/mod-sandbox`).
- It has no network, files or timers, 16 MB of memory and 50 ms per call.
- Mods run only in the terminal and desktop hosts. They never run on the web page or phones,
  and `laelaps ui push` never uploads them.

## Sandboxes and workspaces

A cloud workspace is a Cloudflare Container owned by one Workspace Durable Object in the
Workspace Worker (`sm-workspace`, [workers/workspace](../workers/workspace/README.md)). The hub
reaches it through its `WORKSPACE` binding. Inside the container, `sm --host sandbox` runs and
tunnels back to the hub as a machine of kind `sandbox`. The sandbox reaches the hub as
`http://hub.internal`.

**Start.** An org owner or admin calls `POST /v1/workspaces/{id}/runner`:

1. The hub mints a short-lived machine credential for the runner.
2. It resolves the requested `image` to a digest. This can be a tag registered in
   `GET /v1/images`, or the org's default when `image` is left out.
3. It asks the Workspace DO to start a container from that digest.
4. The Workspace Worker maps the digest to an entry in its deployed image map
   (`ctx.container.images`).

A digest that was not deployed with the Worker is refused with `400 invalid_argument`. The
start waits up to 60 s for the container. If the container fails, the hub returns
`502 sandbox_error` and revokes the credential. The table of accepted references is in
[spikes/sandbox-lifecycle.md](spikes/sandbox-lifecycle.md), "Image references".

**Sleep.** The DO sets an alarm `sleepAfterMs` after the last activity it sees. The default is
10 minutes, and a start can set `sleep_after_ms`. When the alarm fires, the DO:

1. backs up `/workspace` and `/home/runner/.sm` to R2 (`sm-workspace-backups`);
2. stops the container.

If the backup fails, the DO retries a minute later, so a workspace is never stopped without its
backup.

**Keep-alive.** The runner's work goes over the tunnel to the Machine DO, which the Workspace DO
cannot see. So the Machine DO of a sandbox calls the Workspace DO's `touch` when work passes
through it, at most once every 30 s. Work means commands and events, not pings or presence. A
silent tool call that runs longer than the sleep time can still be put to sleep. For such work,
start with a longer `sleep_after_ms`.

**Wake.** `POST /v1/workspaces/{id}/runner/wake` (admin):

1. mints a new credential and keeps the runner's resume token;
2. starts the container from the same image;
3. restores both backups.

The runner reads its state after the restore and resumes its tunnel as the same machine. If the
wake fails, the new credential is revoked and the workspace stays asleep.

**Wake on the next message.** A cloud workspace (`POST /v1/workspaces`) also wakes by itself
when a prompt or command is queued for its sandbox machine while the runner is away. The Machine
DO asks the A2A Worker once per sleep (again after 2 minutes if the runner has not come back),
and the A2A Worker wakes it as above, acting for the workspace's owner while they are still an
admin. It is audited as `workspace.runner_wake` with `trigger: "message"`. A workspace stopped by
hand, or one waiting in the admission queue, stays as it is. The command waits in the machine's
outbox and goes down when the runner says `hello`. `DELETE
/v1/workspaces/{id}/runner` stops the workspace and revokes the machine.

Still open (see [ledger/STATUS.md](ledger/STATUS.md)):

- keep-alive during pending approvals and the full lifecycle (M1A-010);
- previews (M1A-011);
- checkpoints (M1A-012);
- workspace create with an egress allowlist (M4-002);
- credential injection from Secrets Store (M4-004);
- the sandbox screens in the app (M7-012).

## Image versions

The workspace image is `images/workspace`. It contains `sm`, built for musl and checked by
sha256. A new version becomes startable in four steps:

1. **Push to `main`.** A change to `images/workspace/`, `crates/runner/`, `crates/protocol/` or
   `Cargo.*` runs `workspace-image.yml`. It builds the image and an SBOM, and pushes
   `sm-workspace:<commit sha>` to the Cloudflare registry.
2. **Automatic deploy.** `workspace-image.yml` then dispatches `deploy-workspace.yml`. Before
   it deploys, `collect-image-digests.sh` finds the images of the last 10 first-parent commits
   of `main` in the registry and reads their digests. It puts the digests pinned in
   `WORKSPACE_IMAGE_DIGESTS` first, removes duplicates and keeps at most 90.
   `add-image-digests.sh` then adds each digest to the Worker's image map as `v-<hex>`. The
   container runtime starts only images that were deployed this way.
3. **Register.** From your Mac, signed in with `laelaps ui login` as an owner or admin, run:

   ```sh
   scripts/register-image.sh                  # the latest main commit with a successful image run
   scripts/register-image.sh <sha> --default  # a given commit, and make it the org default
   scripts/register-image.sh --dry-run        # check only
   ```

   The script reads the digest, writes a release with the tag `YYYY.MM.DD-<sha12>`, uploads
   the SBOM and calls `POST /v1/images`. With `--default`, it also calls
   `POST /v1/images/{tag}/default`. `SM_HUB_TOKEN` is not stored in GitHub, so CI cannot do
   this step.
4. **Pin older versions.** A version whose commit is older than the last 10 stays startable
   only while its digest is in the repository variable `WORKSPACE_IMAGE_DIGESTS`
   (space-separated). Pin the org default and any version that workspaces still run, then run
   `deploy-workspace`. `register-image.sh` prints the `gh variable set` command.

A workspace wakes on the image it started from, so that image must stay deployed.

## Operating it

**Started while it is typed** (M7-020). The page asks for a task's workspace at its first words
(`ui/screens/early.ts`, `POST /v1/workspaces/early`), and the create that Start sends takes it when
everything but the name and the words is the same (`hub::workspaces::early`). The hub then leaves the
task's work branch in the runner's state folder, and the runner puts the clones on it, from the newest
commit, before the first task (`runner::launch_branch`, `sidecar::repo::settle`). One that no task took is
archived by the A2A Worker's minute cron (`sweep_early`). Typing a message to a task whose workspace sleeps
wakes it through the same gate as the message would. To turn it off, revert the change: nothing else
depends on it.

**Live check.** `HUB=<hub URL> scripts/live-hub-check.sh` runs a sandbox through a deployed
hub:

1. starts it;
2. waits for its machine to come online;
3. lets it sleep;
4. wakes it;
5. waits for it to come online again;
6. stops it.

It prints each step's time and `PASS`. Set `IMAGE=<tag>` or `IMAGE=workspace` to pick the image
(the default is the org default). The session comes from `SM_SESSION_TOKEN` or the Keychain
entry that `laelaps ui login` writes. The check uses about 2 minutes of container time. The latest
recorded run is in [spikes/sandbox-lifecycle.md](spikes/sandbox-lifecycle.md).

**Secrets (names only).** How to set and rotate them: [ops/hub.md](ops/hub.md) and
[ops/secrets.md](ops/secrets.md).

| Where | Names |
| --- | --- |
| GitHub repository secrets | `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID` |
| GitHub repository variables | `HUB_URL`, `WORKSPACE_IMAGE_DIGESTS` |
| Hub Worker secrets (`--env production`) | `SIGNIN_EMAIL`, `MASTER_KEY` (or the `MASTER_KEY_STORE` binding; `MASTER_KEY_PREVIOUS` during a rotation), `BOOTSTRAP_OWNER_TOKEN`, `VAPID_PRIVATE_KEY`, `VAPID_SUBJECT`, `ATTACHMENT_SIGNING_KEY`, `FLEET_TOKEN_KEY` |
| A2A Worker secrets (`sm-hub-a2a`, `--env production`) | `GITHUB_APP_PRIVATE_KEY`, `GITHUB_APP_ID` (workspace tokens), `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET` (GitHub sign-in) ([ops/github-app.md](ops/github-app.md)) |
| Local only, never stored in GitHub | `SM_SESSION_TOKEN` / `SM_HUB_TOKEN` (an owner or admin session) |

Without `SIGNIN_EMAIL`, email sign-in returns `503`; without the GitHub App's client id and
secret, GitHub sign-in does. Without `VAPID_PRIVATE_KEY`, no pushes are sent.
Without `ATTACHMENT_SIGNING_KEY`, attachments fail closed. Without a master key, the org
credential routes return `503`.

**What the owner does by hand.** Everything else is CI.

- Set the repository secrets and variables above.
- Run `deploy-workspace` by hand once before the first hub deploy.
- Set the hub Worker secrets with `wrangler secret put` after the first deploy.
- Register each image version with `scripts/register-image.sh`, choose the default, and pin
  older versions in `WORKSPACE_IMAGE_DIGESTS`.
- Run `scripts/live-hub-check.sh` after changes to sandboxes or images.
- Approve each new computer in the app.
- Complete the items waiting on a person in [ledger/STATUS.md](ledger/STATUS.md), "Waiting on
  the human". One of them is the model key in Cloudflare Secrets Store (M0-020).

Recovery is in [ops/dr.md](ops/dr.md) and alerts are in [ops/alerts.md](ops/alerts.md).
