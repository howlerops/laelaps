# Hub Worker

`hub` is the hub Cloudflare Worker: Rust compiled to wasm32 with `worker-build`, with no tokio
runtime. In production it is the script `sm-hub-production` at `<hub URL>`.

The hub handles:

- email sign-in, sessions and machine pairing;
- threads and machines, each in its own Durable Object (`Thread` and `Machine` in `src/do/`);
- the runner tunnel, approvals and push notifications;
- attachments, org credentials, members, presets, backups and retention;
- image versions and workspaces;
- the nsh app, served at `/`.

Two Workers sit beside it. The hub forwards the A2A and UI profile routes to the A2A Worker
(`crates/a2a-worker`), and it binds the Flow DO in `crates/flows-worker`. It also binds the
Workspace DO (`workers/workspace`).

## Routes

The route table is `src/router.rs`. The contract is
[docs/specs/client-api.md](../../docs/specs/client-api.md), and the tunnel is
[docs/specs/tunnel.md](../../docs/specs/tunnel.md). Each area has a module under `src/`, for
example `auth/`, `machines/`, `threads/`, `images/`, `workspace_do/` and `uiprofile/`.

## Bindings and config

`wrangler.toml` holds the bindings:

- D1 `DB` (migrations in `migrations/`);
- R2 `BLOBS` and `BACKUPS`;
- queues;
- rate limits;
- `send_email`;
- the Durable Objects.

Wrangler environments do not inherit bindings, so `[env.production]` repeats them. The
resources are listed in [docs/ops/hub.md](../../docs/ops/hub.md) and the secrets in the same
file. Secret names only, never values.

## Size budget

The gzip'd hub bundle must stay under 1 MiB. `cargo run -p cli -- e2e tracer` checks this for
the hub, the Flow DO Worker and the A2A Worker (`BUNDLE_LIMIT_GZIP` in
`crates/cli/src/e2e/tracer.rs`). Large dependencies go in a Worker of their own: the flow engine
is in `flows-worker` for this reason. The breakdown is in
[docs/spikes/hub-size.md](../../docs/spikes/hub-size.md). Do not enable `strip`, because it
breaks worker-build 0.8.7. The release build uses the `wasm-release` profile and
`cli wasm strip-names`.

## Test

```sh
cargo test -p hub                              # unit tests
bash scripts/hub-test.sh smoke                 # one integration test (tests/<name>.rs) against wrangler dev --local
HUB_DEV_FIXTURES=0 bash scripts/hub-test.sh smoke
cargo build -p hub --target wasm32-unknown-unknown
```

`scripts/hub-test.sh` builds the Worker and applies the D1 migrations locally. It runs
`wrangler dev --local` with random secrets and stops it afterwards. It never deploys.

## Deploy

`.github/workflows/deploy-hub.yml` deploys the hub. It runs the D1 migrations, then deploys the
Flows Worker, the A2A Worker and the hub, in the order the bindings need. Then it checks
`/healthz`. See [docs/ops/hub.md](../../docs/ops/hub.md).
