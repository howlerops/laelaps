# Preview environment (sandbox spikes)

The preview environment is a short-lived copy of the Workspace Durable Object Worker used by the
sandbox spikes (M0-009, later M0-010/M0-011). It exists only while
`.github/workflows/sandbox-spike.yml` runs.

| | |
|---|---|
| Worker | `sm-workspace-preview` (workers/workspace, `wrangler deploy --env preview`) |
| Image | `workspace`: images/workspace/Dockerfile, built by wrangler in CI with the musl `sm` pinned by sha256 (`build_vars.SM_SHA256`), digest-pinned at deploy. No local docker build. |
| Bindings | `WORKSPACE` (Durable Object `WorkspaceDO`, SQLite, owns the container, `scheduling_policy = durable_object`), `BACKUPS` (R2 `sm-workspace-backups`, prefix `preview/backups/`) |
| URL | its own workers.dev URL, masked in the job log |
| Auth | `HTTP_TOKEN` secret: 32 random bytes made by the workflow for that run, masked, never stored. Without it the HTTP entry answers 404. |
| Egress | off (`enableInternet: false` on every start) |
| Main process | the spike starts with `mode: "idle"` (`sleep infinity`). The image's CMD, `sm --host sandbox`, exits with code 1 without `SM_HUB_URL` and `SM_MACHINE_CREDENTIAL`, which only the hub passes (M1A-016); the first run, 50340607625, failed that way. |

## Run it

Actions > sandbox-spike > Run workflow (inputs: `runs`, default 5; `instance`, default
`standard-2`). It costs container time on the account: Workers Paid includes 25 GiB-hours of
memory and 375 vCPU-minutes a month ([pricing](https://developers.cloudflare.com/containers/platform/pricing/)).

The workflow:

1. builds the musl `sm` and pins its sha256 in the image's build_vars;
2. `wrangler deploy --env preview`, then `wrangler secret put HTTP_TOKEN --env preview`;
3. `cli spike sandbox-smoke --env preview --runs N --instance T` (crates/cli/src/spike.rs);
4. always `wrangler delete --env preview --force`, and fails if the script is still there;
5. always deletes the preview's container application (workers/workspace/scripts/delete-preview-apps.sh),
   which `wrangler delete` leaves behind. A leftover one makes the next deploy fail with
   "Container application settings were not fully applied", so the script also runs before the deploy.

Results: the job summary and the `sandbox-smoke` artifact (JSON). docs/spikes/sandbox-smoke.md
keeps the numbers.

## Production is different

`sm-workspace` (`--env production`) has `workers_dev = false` and `preview_urls = false` and never
sets `HTTP_TOKEN`: only the hub reaches it, through its `WORKSPACE` binding.
