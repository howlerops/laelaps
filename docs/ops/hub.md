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
| R2 | `sm-hub-blobs` | hub attachments (`BLOBS`) |
| R2 | `sm-workspace-backups` | Workspace DO backups (`workers/workspace`, `BACKUPS`) |
| Queue | `sm-hub-notify` | push notifications (`NOTIFY` producer + consumer) |

The `[env.production]` section of `crates/hub/wrangler.toml` that binds these (bindings are not
inherited by Wrangler environments) is in place (M2-015).

## Deploy (M2-015)

`[env.production]` in `crates/hub/wrangler.toml` binds the resources above (Worker name
`sm-hub-production`). [`.github/workflows/deploy-hub.yml`](../../.github/workflows/deploy-hub.yml) runs on a
push to `v2` that touches `crates/hub/`, `crates/protocol/`, `ui/` or the workflow, and on manual
dispatch: build cli and the hub (`wasm-release`), `wrangler d1 migrations apply DB --remote --env production`,
`wrangler deploy --env production`, then `GET /healthz` must be 200.

The static assets come from `scripts/hub-assets.sh`, which the `[build]` command runs: the nsh app
(`ui/`, `nsh package --target web`) at `/` and its service worker (`ui/sw.js`) at `/sw.js`
(M7-009b7; `/app/…` answers 308 to `/`). The workflow installs nsh and sets `SM_REQUIRE_UI=1`, so a
deploy without the packaged app fails. A local `wrangler dev` without nsh serves a placeholder at `/`.

Set in the repo (Settings, Secrets and variables, Actions); names only here:

- Secrets: `CLOUDFLARE_API_TOKEN` (Workers Scripts, D1, Queues edit on the account),
  `CLOUDFLARE_ACCOUNT_ID`. Without them the job prints a notice and ends green, deploying nothing.
- `HUB_URL` (variable or secret): the hub's https origin, for the health check. Unset: the check is skipped.

Before the first hub deploy, the Workspace DO Worker must exist: the hub's `WORKSPACE` binding points
at the script `sm-workspace` (`workers/workspace`), and a deploy that references a missing script
fails. [`.github/workflows/deploy-workspace.yml`](../../.github/workflows/deploy-workspace.yml)
(M2-015c) deploys it. On every run it builds the musl `sm`, writes its sha256 into the image's
`build_vars`, and runs `wrangler deploy --dry-run --env production`, which builds the workspace image
(`images/workspace`, M0-008c) with Docker. On a push to `main` that touches `workers/workspace/`,
`images/workspace/`, `crates/runner/` or `crates/protocol/`, or on manual dispatch, it then runs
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
serves the A2A routes (client-api.md §5.15) and, since M2-004b, the GitHub sign-in routes
(`/v1/auth/github/...` and `/auth/github/callback`); the hub forwards them through its `A2A`
service binding and hands their redirects back unfollowed. So the GitHub sign-in config lives on
this Worker, not the hub (below). It shares the hub's D1 database and reaches the hub's Thread DOs by
`script_name`, so the two Workers bind each other. The workflow checks whether
`sm-hub-a2a-production` exists; on the first deploy it deploys `--env bootstrap` (the same Worker
without the `THREAD` binding) before the hub, and after the hub it deploys `--env production`.
Until that last step a first deploy's A2A calls that need a thread fail; later deploys skip the
bootstrap. The tracer checks its bundle against the same budget. Since M5C-012 it also binds the Flow DO
(`FLOW`, `script_name` `sm-hub-flows-production`, in every env including `bootstrap`) to run flows
published as A2A agents; the workflow deploys the Flow DO Worker first, so the binding resolves.
Since M2B-018 it also binds the hub's Machine DOs (`MACHINE`, `script_name` `sm-hub-production`,
like `THREAD` left out of `bootstrap`) to reach agents on a runner's own network through its tunnel
(`sm relay add`, tunnel.md §3.9); until the last step of a first deploy those relayed agents fail too.

The agent registry (client-api.md §5.16, M2-004) also runs there. It is the only part of the hub
that fetches URLs an admin gives: outside agents' cards and key sets, after asking
`cloudflare-dns.com` (DNS-over-HTTPS) where each name points. Nothing to configure.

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
```

Generate them without printing the values, for example:

```
openssl rand -hex 32 | wrangler secret put ATTACHMENT_SIGNING_KEY --env production
openssl rand -hex 32 | wrangler secret put FLEET_TOKEN_KEY --env production
openssl ecparam -name prime256v1 -genkey -noout | openssl ec -outform DER 2>/dev/null | tail -c +8 | head -c 32 \
  | base64 | tr '+/' '-_' | tr -d '=\n' | wrangler secret put VAPID_PRIVATE_KEY --env production
```

Without `ATTACHMENT_SIGNING_KEY` the attachment routes fail closed; without `VAPID_PRIVATE_KEY` no
pushes are sent.

GitHub sign-in (M2-003d) is served by the A2A Worker (M2-004b), so its config goes there, in
`crates/a2a-worker`:

```
wrangler secret put GITHUB_CLIENT_SECRET --env production  # the OAuth App's client secret
```

and the vars `GITHUB_CLIENT_ID` and, if set, `HUB_PUBLIC_URL` in its `[env.production.vars]`.
Var `BOOTSTRAP_OWNER_GITHUB_LOGIN` (optional, M2-003f): set it to the GitHub login of the first owner in the A2A Worker's `[env.production.vars]`; that owner's first GitHub sign-in then makes them the owner, however old their account is. Once they have signed in, the var does nothing more.

Generate the master key with `openssl rand -base64 32`. Never paste any of these into chat,
a commit, a log or the ledger.

The master key can come from a Secrets Store binding instead (`MASTER_KEY_STORE`, commented in
`wrangler.toml`). Rotating it, and the per-credential rotation, are in docs/ops/secrets.md.
