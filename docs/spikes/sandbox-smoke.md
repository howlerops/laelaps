# Sandbox spike: start, exec, stop, wake (M0-009)

Run: sandbox-spike workflow run 50353350898 (2026-12-18, main db8f861), `cli spike
sandbox-smoke --env preview --runs 5 --instance standard-2`, on the preview Worker
`sm-workspace-preview` (docs/ops/preview-env.md). Full JSON: the run's `sandbox-smoke` artifact.

| | |
|---|---|
| Instance | `standard-2` |
| Image | `workspace` (images/workspace/Dockerfile, built by wrangler in CI, digest-pinned at deploy) |
| Main process | `mode: "idle"` (`sleep infinity`), not the runner: see "SDK and platform notes" |
| Egress | off (`enableInternet: false`) |
| Kernel | `6.18.66-cloudflare-microvm-2026.12.2`, x86_64 |
| Result | 5 of 5 runs passed: `uname -a`, write then read a file, stop, wake, stop |

## Timings (ms, nearest-rank percentiles)

| | n | p50 | p95 | max |
|---|---|---|---|---|
| Cold start (start call to first `uname -a` answer) | 5 | 597 | 28 780 | 28 780 |
| Wake after stop (start again to first answer) | 5 | 132 | 151 | 151 |
| Stop | 5 | 171 | 190 | 190 |
| `exec true` round trip | 15 | 40 | 80 | 80 |

Cold starts per run, in order: 28 780, 12 973, 535, 597, 241. The first starts on a fresh
deploy pay for the image reaching the host (the image carries Rust, Node, Bun and the ACP
adapters); once a host has it, a start takes well under a second. Wake after stop was
96 to 151 ms in every run, so a stopped workspace comes back fast as long as it lands on a host
that still has the image. Exec round trips include the Worker, the Durable Object and the
container exec, measured from a GitHub runner.

What this means for the plan: the first workspace after an image release can take up to about
30 s, so the hub should show "starting" rather than time out early, and an image release should
warm hosts before users hit it (a follow-up for M4-001's release pipeline). Idle stop and wake
(M0-011) look cheap enough to stop idle workspaces aggressively.

## SDK and platform notes

- **The runner can't be the main process without the hub.** The image's CMD is
  `sm --host sandbox`. At the time `sm` had no `--host` flag and exited with code 1 ("unknown
  flag"); since M1A-016 it exits with code 1 without `SM_HUB_URL`, `SM_MACHINE_ID` and
  `SM_MACHINE_CREDENTIAL`. The first run (50340607625) failed all 5 runs that way: the container answered once, then
  exited. The Workspace DO's `start` now takes `mode` (`runner`, the default, or `idle`, which
  sets the Container `entrypoint` to `sleep infinity`); the spike uses `idle`. The hub passing
  the credential in the start env is M1A-016.
- **`wrangler delete` leaves the container application behind.** With
  `scheduling_policy: durable_object`, deleting the Worker removes its Durable Object namespace
  but not its container application (`sm-workspace-preview-workspacedo-preview`). The next
  deploy then fails with "Container application settings were not fully applied" (runs
  50345500751 and 50347329265). workers/workspace/scripts/delete-preview-apps.sh deletes it
  before the deploy and after the delete; Cloudflare's docs describe the same leftover for
  Previews.
- **The HTTP entry needs its own auth.** The Worker's `/w/<id>/rpc/*` routes had none; production
  now turns off workers.dev and the entry needs a bearer `HTTP_TOKEN` (PR 70). The preview gets a
  fresh random token per run.
- Container `exec` and `destroy` behaved as documented; no Sandbox SDK call was needed for this
  spike beyond the native Container API. DirectoryBackup and snapshots are M0-010.
