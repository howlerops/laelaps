# Laelaps

Laelaps (formerly Sprite Machine) is the backend for running coding agents on your own
machines and in cloud sandboxes. You can follow them and answer their questions from anywhere.
The agent harness is oh-my-pi (`omp`); the other ACP agents (Claude Code, Codex, opencode,
Gemini, goose) still work. The main client is the Herdr app. Our own screens are one nsh app
that covers what Herdr lacks: the inbox across machines, approvals, machines and sandboxes,
members and settings. Everything meets at a hub on Cloudflare.

The direction is in [docs/PLAN-rev7-omp-herdr-nsh.md](docs/PLAN-rev7-omp-herdr-nsh.md). How the
parts work together is in [docs/how-it-works.md](docs/how-it-works.md).

## How the pieces fit

```text
 you                                  Cloudflare (one account)
 ───                                  ────────────────────────
 nsh app ── web page at <hub URL> ─┐
         ── terminal: `laelaps ui`      ├─ HTTPS ─▶ hub Worker (sm-hub-production)
         ── desktop window ────────┘            routes, Thread DO, Machine DO, static app
                                                 │   │            │            │
 your machines                                   │   │ service    │ script     │ DO binding
 ─────────────                                   │   ▼ binding    ▼ name       ▼
 `sm` runner ── tunnel (WebSocket) ─────────────▶│  A2A Worker   Flow DO      Workspace Worker
   └─ omp / other ACP agents                     │  (A2A routes, Worker       (sm-workspace):
                                                 │   UI profile)  (flows)     one Workspace DO per
 Herdr app ── `laelaps connect <machine>` ───────────▶│                            sandbox, a Cloudflare
                                                 │                            Container that sleeps
                                                 ▼                            and wakes; `sm` runs
                                    D1 (sm-hub) · R2 (blobs, backups)          inside and tunnels
                                    · queues (notify, A2A push)                back to the hub
```

- **Hub Worker** (`crates/hub`, Rust to wasm32): sign-in, threads, machines, approvals, push,
  images, workspaces. It serves the nsh app at `/`.
- **A2A Worker** (`crates/a2a-worker`): the A2A routes and the UI profile routes. The hub
  forwards these to it.
- **Flows Worker** (`crates/flows-worker`): the Flow Durable Object, one per flow run.
- **Sketch Worker** (`crates/sketch-worker`): opens the sketches of ideas, web pages an agent built,
  on an address of their own.
- **Page Worker** (`crates/page-worker`): the room of an idea's page, where several people write
  at once.
- **Workspace Worker** (`workers/workspace`, TypeScript): starts, stops, backs up and wakes
  sandbox containers.
- **`sm`** (`crates/runner`): pairs a machine with the hub and drives agents over ACP. It
  keeps a tunnel to the hub and runs `laelaps ui`.

## Getting started

You need a deployed hub (see [Deploying](#deploying)) and `sm` on your machine. Ours is at
<https://laelaps.howlerops.com> (`https://hub.howlerops.com` still works for machines and
scripts set up with it). Build `sm` from this repository:

```sh
cargo build --release -p runner --bin sm   # the binary is target/release/sm
```

1. **Sign in.** Open the hub's URL and enter your email address. The hub mails a sign-in link
   only to the one address the operator set (`SIGNIN_EMAIL`). The link works once, for 15
   minutes.
2. **Connect a machine.** Run `laelaps login --hub <hub URL>`. It shows a code. In the app, go to
   Machines, choose Add a computer and type that code.
3. **Install the harness.** `laelaps setup` checks for omp, says how to install it (it needs Bun)
   and runs omp's provider login. `laelaps doctor` reports what is missing.
4. **Work.** Run `sm` for a local session, or `laelaps rc` to share the machine with the hub.
5. **Open the app in a terminal.** `laelaps ui` runs the nsh app in this terminal, for example in a
   Herdr pane. It needs [nsh](https://nsh.dev). `laelaps ui --target web` and the desktop targets
   run the same app.
6. **Make it yours.** `laelaps ui init` writes `~/.config/laelaps/ui` with an `AGENTS.md`.
   Edit the files, or ask an agent to. Then `laelaps ui login` (an email link, once) and
   `laelaps ui push` to sync them to the web page and phones. `laelaps ui help` lists every subcommand.
   Details: [docs/ux/customizing.md](docs/ux/customizing.md).

## Repository layout

| Path | What |
| --- | --- |
| `crates/` | Rust: the hub, A2A and flows Workers, the `sm` runner, `cli` (e2e checks, image release), protocol, client core, edges |
| `workers/` | the Workspace Worker (TypeScript): one Durable Object per sandbox container |
| `ui/` | the nsh app (TSX): web page, `laelaps ui`, desktop window |
| `images/` | the workspace container image (`images/workspace`) |
| `packages/` | `omp-bridge`, the omp extension that sends omp sessions to `sm` |
| `scripts/` | dev setup, local hub tests, hub assets, image registration, the live hub check |
| `docs/` | plan, specs, UX standard, ops runbooks, spikes, the work ledger |
| `spikes/`, `examples/` | spike code (nsh, Herdr, Cloudflare) and a bring-your-own A2A agent |

## Development

Toolchain: stable Rust from `rust-toolchain.toml`, which adds the musl, wasm32 and wasip2
targets. You also need Node 22, wrangler 4.154.0, worker-build 0.8.7 and nsh 0.12.0 for the app.
On Linux, `bash scripts/setup-dev.sh` installs them. See [docs/dev.md](docs/dev.md).

```sh
cargo test --workspace                 # all Rust tests
cargo run -p cli -- e2e tracer         # runner + local hub + mock agent, end to end; checks bundle sizes
bash scripts/hub-test.sh smoke         # one hub test (crates/hub/tests/<name>.rs) against wrangler dev --local
```

The app (`ui/`):

```sh
(cd ui && nsh check)                   # type check
(cd ui && nsh test tests/address.test.ts)
bash ui/e2e/run.sh                     # app tests against a local hub (ui/e2e/hub.sh), headless
bash ui/e2e/run.sh --target tui        # the same in nsh's terminal host
```

The Workspace Worker: `npm ci`, `npm run typecheck` and `npm test` in `workers/workspace`.

Local hubs run under `wrangler dev --local` with random per-run secrets and `DEV_FIXTURES=1`.
They never deploy or touch a remote resource.

CI (`.github/workflows/rust.yml`, on pushes and PRs to `main` and `v2`):

| Job | What |
| --- | --- |
| `linux` | fmt, clippy, `cargo test --workspace`, wasm32 builds of the three Workers, no tokio in them |
| `macos` | `cargo test --workspace` |
| `tracer` | `cli e2e tracer`, `omp`, `connect`, `byo`, `ui`, `rc` against a local hub |
| `ui` | `nsh check`, service worker tests, packaging, app tests headless, in the terminal and in Chrome |
| `omp-bridge` | the extension's tests, then a real omp through `sm` |

## Deploying

Each workflow deploys to one Cloudflare account. Without the deploy secrets it prints a notice,
ends green and deploys nothing.

| Workflow | Deploys | When |
| --- | --- | --- |
| `deploy-hub.yml` | D1 migrations, the Flows Worker, the A2A Worker, the hub Worker with the packaged app; then checks `/healthz` | push to `main` or `v2` touching the hub, Workers, protocol, `ui/` or `Cargo.*`; manual |
| `deploy-workspace.yml` | the Workspace Worker and its image, plus the recent image versions by digest | push to `main` touching `workers/workspace/`; dispatched by `workspace-image.yml`; manual. PRs build only. |
| `workspace-image.yml` | builds the image and its SBOM, pushes `sm-workspace:<sha>` to the Cloudflare registry, then dispatches `deploy-workspace` | push to `main` touching `images/workspace/`, `crates/runner/`, `crates/protocol/` or `Cargo.*`; manual. PRs build only. |
| `sandbox-spike.yml` | a short-lived preview Workspace Worker for a spike, deleted after | manual only |

The Workspace Worker must exist before the first hub deploy. Run `deploy-workspace` once by
hand.

Names only (values are never in the repo):

- Repository secrets: `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`.
- Repository variables: `HUB_URL` (for the health check) and `WORKSPACE_IMAGE_DIGESTS` (older
  image versions to keep startable).
- Hub Worker secrets, set by hand with `wrangler secret put … --env production`:
  `SIGNIN_EMAIL`, `MASTER_KEY`, `BOOTSTRAP_OWNER_TOKEN`, `VAPID_PRIVATE_KEY`, `VAPID_SUBJECT`,
  `ATTACHMENT_SIGNING_KEY`, `FLEET_TOKEN_KEY`.

After an image push, register the new version from your Mac:
`scripts/register-image.sh [<sha>] [--default]`. To check a deployed hub end to end, run
`HUB=<hub URL> scripts/live-hub-check.sh`.

## More docs

- [How it works](docs/how-it-works.md): auth, the app, sandboxes, image versions, operating it
- [Plan rev 7](docs/PLAN-rev7-omp-herdr-nsh.md) and [ADRs](docs/adr/)
- Specs: [client API](docs/specs/client-api.md), [tunnel](docs/specs/tunnel.md),
  [turn events](docs/specs/turn-event.md), [laelaps connect](docs/specs/connect.md)
- UX: [standard](docs/ux/standard.md), [customizing](docs/ux/customizing.md)
- Ops: [hub](docs/ops/hub.md), [secrets](docs/ops/secrets.md), [recovery](docs/ops/dr.md),
  [alerts](docs/ops/alerts.md)
- Sandboxes: [lifecycle spike and live check](docs/spikes/sandbox-lifecycle.md)
- Work status: [docs/ledger/STATUS.md](docs/ledger/STATUS.md)
- Directory READMEs: [ui/](ui/README.md), [workers/workspace/](workers/workspace/README.md),
  [crates/hub/](crates/hub/README.md)

The v1 TypeScript apps were retired on 2026-11-10. The last v1 commit is on the `v1-final`
branch.
