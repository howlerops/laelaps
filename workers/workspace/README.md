# Workspace Worker

The Workspace Worker runs the cloud sandboxes. Each workspace has one Durable Object
(`WorkspaceDO`), and that object owns one Cloudflare Container. It is the only Worker in
TypeScript.

- Production script: `sm-workspace`. It has no public URL. Only the hub reaches it, through its
  `WORKSPACE` Durable Object binding.
- The container image is built from [`images/workspace`](../../images/workspace).
- Backups go to the R2 bucket `sm-workspace-backups` (binding `BACKUPS`).
- Sandboxes reach the hub as `http://hub.internal` (binding `HUB`).

How it fits with the hub: [docs/how-it-works.md](../../docs/how-it-works.md), "Sandboxes and
workspaces".

## What it does

The hub calls these JS RPC methods (`src/index.ts`):

| Method | What |
| --- | --- |
| `start` | starts the container from an image, in runner or idle mode |
| `stop` | stops the container. After a wake it deletes the sleep backups; while asleep it keeps them. |
| `status` | reports the workspace's state |
| `exec` | runs a command in the container |
| `backup`, `restoreBackup`, `deleteBackup` | R2 directory backups (`DirectoryBackup`) |
| `snapshot`, `restore` | container snapshots |
| `preview` | a preview port |
| `touch` | marks activity. The hub's Machine DO calls it while the runner works (keep-alive). |
| `wake` | starts the container again on the same image, restores the sleep backups and lets the runner resume |

**Sleep.** The DO sets an alarm `sleepAfterMs` after the last activity. The default is 10
minutes (`DEFAULT_SLEEP_AFTER_MS` in `src/types.ts`). When the alarm fires, it backs up
`/workspace`, `/home/runner/.sm` and `/home/harness/.claude` (Claude Code's config dir, with the
owner's own sign-in, M4-008b), then stops the container. A failed backup is retried a minute
later.

**Terminal (M4-008b).** `GET /terminal?program=&cols=&rows=` with `Upgrade: websocket` runs one
of Claude Code's fixed programs (`login`, `status`, `claude`, `continue`, `logout`) as `harness`
in a pseudo-terminal in `/workspace` (`src/terminal.ts`). Only the A2A Worker reaches it, after
checking the caller is the workspace's owner (docs/ops/harness-login.md). Nothing of it is logged.

**Copied logins (M4-008c).** `setup-token` (a terminal program) saves the owner's long-lived Claude
token in `/home/harness/.claude/laelaps/oauth-token` without showing it. `loginStatus` says whether
that file is there; `exportLogin` hands another workspace of this Worker a backup handle of it (a
staged backup of that one file while running, the sleep backup while asleep). A `start` with
`loginFrom` (another workspace's DO name) asks that DO, restores into a scratch dir and keeps only
the token file. Only handles cross between DOs; the hub never sees the token.

## The image map

The container runtime starts only images that wrangler deployed with the Worker. These are the
entries in `containers[0].images` of `wrangler.jsonc`:

- `workspace` is the image built from the Dockerfile at deploy.
- `v-<hex>` entries are added just before each deploy, one per registered image version, as
  `registry.cloudflare.com/<account>/sm-workspace@<digest>`.

`resolveImage` in `src/sandbox.ts` maps what the hub sends (a digest, a name in the map or a
full registry reference) to one of these entries. Anything else is `400 invalid_argument`.
After `start()` returns, a container can still fail, so the Worker waits for the container to
come up (at most 60 s). A container that fails or exits fails the start with
`502 sandbox_error`.

## Layout

| Path | What |
| --- | --- |
| `src/index.ts` | the `WorkspaceDO` class (RPC, alarm) and the Worker entry |
| `src/core.ts` | the state machine and validation, over a `SandboxPort` |
| `src/port.ts` | the `SandboxPort` seam |
| `src/sandbox.ts` | the real port: `ctx.container` and `@cloudflare/sandbox` 1.0 |
| `src/fake.ts` | an in-memory port for tests and `wrangler dev` (`DEV_FAKE_SANDBOX=1`) |
| `src/types.ts` | request and response shapes, instance types, defaults |
| `test/` | vitest tests in the Workers pool |
| `wrangler.jsonc` | `production` (what CI deploys) and `preview` (the spike's short-lived Worker) |

## Scripts

| Script | What |
| --- | --- |
| `scripts/collect-image-digests.sh [<ref>] [sha256:…]` | lists the digests to deploy: the pinned ones first, then the images of the last 10 first-parent commits found in the registry |
| `scripts/add-image-digests.sh <preview\|production> sha256:…` | adds those digests to the image map in `wrangler.jsonc`. Needs `CLOUDFLARE_ACCOUNT_ID`. |
| `scripts/test-collect-image-digests.sh` | tests the collector with a fake wrangler and crane |
| `scripts/dev-smoke.sh` | `wrangler dev` with the fake sandbox, then start, status and stop over HTTP |
| `scripts/image-probe.sh` | checks which image references a start accepts, on the preview Worker (`sandbox-spike.yml`, spike `image-probe`) |
| `scripts/delete-preview-apps.sh` | deletes the preview Worker's leftover container application |

## Develop and test

```sh
npm ci --ignore-scripts
npm run typecheck
npm test
bash scripts/test-collect-image-digests.sh
```

Real containers, backups and restores need a deployed environment. The `sandbox-spike` workflow
deploys a preview Worker, runs a spike and deletes the Worker afterwards.

## Deploy

`.github/workflows/deploy-workspace.yml` deploys `--env production`:

- on a push to `main` that touches this directory;
- when `workspace-image.yml` dispatches it after pushing a new image;
- by hand.

It builds the musl `sm`, pins its sha256 in the image's `build_vars`, adds the image digests and
deploys. Image versions and registration: [docs/ops/hub.md](../../docs/ops/hub.md), "Workspace
image versions".
