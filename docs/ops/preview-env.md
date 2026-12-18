# Preview environment (sandbox spikes)

The preview environment is a short-lived copy of the Workspace Durable Object Worker used by the
sandbox spikes (M0-009, later M0-010/M0-011). It exists only while
`.github/workflows/sandbox-spike.yml` runs.

| | |
|---|---|
| Worker | `sm-workspace-preview` (workers/workspace, `wrangler deploy --env preview`) |
| Images | `workspace`: images/workspace/Dockerfile, built by wrangler in CI with the musl `sm` pinned by sha256 (`build_vars.SM_SHA256`), digest-pinned at deploy. No local docker build. `workspace-next`: the same build with `IMAGE_REV=next` (a label only), so a second digest for the fork spike's image bump. |
| Bindings | `WORKSPACE` (Durable Object `WorkspaceDO`, SQLite, owns the container, `scheduling_policy = durable_object`), `BACKUPS` (R2 `sm-workspace-backups`, prefix `preview/backups/`) |
| URL | its own workers.dev URL, masked in the job log |
| Auth | `HTTP_TOKEN` secret: 32 random bytes made by the workflow for that run, masked, never stored. Without it the HTTP entry answers 404. |
| Egress | off (`enableInternet: false` on every start) |
| Main process | the spike starts with `mode: "idle"` (`sleep infinity`). The image's CMD, `sm --host sandbox`, exits with code 1 without `SM_HUB_URL`, `SM_MACHINE_ID` and `SM_MACHINE_CREDENTIAL`, which only the hub passes (M1A-016). The first run, 50340607625, exited with code 1 because `sm` had no `--host` flag yet. |

## Run it

Actions > sandbox-spike > Run workflow (inputs: `spike`, `sandbox-smoke` or `sandbox-fork`;
`runs`, default 5, smoke only; `size_mb`, default 1024, fork only; `instance`, default
`standard-2`). It costs container time on the account: Workers Paid includes 25 GiB-hours of
memory and 375 vCPU-minutes a month ([pricing](https://developers.cloudflare.com/containers/platform/pricing/)).

The workflow:

1. builds the musl `sm` and pins its sha256 in the image's build_vars;
2. `wrangler deploy --env preview`, then `wrangler secret put HTTP_TOKEN --env preview`;
3. `cli spike sandbox-smoke --env preview --runs N --instance T` (crates/cli/src/spike.rs), or
   `cli spike sandbox-fork --env preview --size-mb N --instance T` (crates/cli/src/spike_fork.rs),
   which deletes its R2 backup at the end. Container snapshots have no delete API; they stay
   in the account's snapshot storage;
4. always `wrangler delete --env preview --force`, and fails if the script is still there;
5. always deletes the preview's container application (workers/workspace/scripts/delete-preview-apps.sh),
   which `wrangler delete` leaves behind. A leftover one makes the next deploy fail with
   "Container application settings were not fully applied", so the script also runs before the deploy.

Results: the job summary and an artifact named after the spike (JSON). docs/spikes/sandbox-smoke.md
and docs/spikes/sandbox-fork.md keep the numbers.

## Production is different

`sm-workspace` (`--env production`) has `workers_dev = false` and `preview_urls = false` and never
sets `HTTP_TOKEN`: only the hub reaches it, through its `WORKSPACE` binding.
