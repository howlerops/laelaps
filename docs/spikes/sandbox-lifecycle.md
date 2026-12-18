# Sandbox spike: idle sleep, keep-alive and wake (M0-011)

Run: sandbox-spike workflow run 50373754328 (2026-12-18, main 4ec5616, which holds PR 81),
`cli spike sandbox-lifecycle --env preview --sleep-after-s 30 --instance standard-2`, on the
preview Worker `sm-workspace-preview` (docs/ops/preview-env.md). Full JSON: the run's job
summary and its `sandbox-lifecycle` artifact.

| | |
|---|---|
| Instance | `standard-2` |
| Sleep time | `sleepAfterMs` 30 000 (the default is 10 minutes) |
| State | a small tree in /workspace/spike written as `harness`, and `/home/runner/.sm/spike-state` (where the runner keeps its resume token) |
| Mode | idle (`StartMode::Idle`): the container runs without `sm`, so no tunnel is involved |
| Result | passed: kept awake while touched, slept on its own, woke with the same content hash |

## Timings

| Step | ms |
|---|---|
| Cold start | 26 289 |
| Last touch to asleep (sleep time 30 000) | 31 664 |
| Sleep backup of /workspace | 877 |
| Sleep backup of /home/runner/.sm | 525 |
| Stop | 146 |
| Wake call, as the client sees it | 795 |
| Wake, as the DO measures it (start, restore 2 directories, ready) | 706 |
| Wake to ready, as the client sees it | 862 |

## How it works

- **Sleep.** The Workspace DO sets an alarm `sleepAfterMs` after the last activity it sees. When
  it fires it backs up `/workspace` and `/home/runner/.sm` (name `sleep`) and stops the
  container. A failed backup logs `sleep_failed` and tries again a minute later, so a workspace
  is never stopped without its backup.
- **Keep-alive during a turn.** The DO sees its own RPCs but not the runner's work, which goes
  over the tunnel to the Machine DO. So the Machine DO of a sandbox machine calls the Workspace
  DO's `touch` when work passes through: a command pushed down, or a runner frame that carries
  work (`event`, `command_result`, `exec_out`, `relay_*`...). Pings, acks and presence do not
  count. Touches are throttled to one per 30 s. In the spike, five touches over 45 s (1.5 times
  the sleep time) kept it running.
- **Wake.** `POST /v1/workspaces/{id}/runner/wake` (admin) checks the workspace is asleep, mints
  a new short-lived credential and has the Machine DO keep the runner's resume token, then
  calls the DO's `wake`: start, restore both backups, and in runner mode `touch
  /home/runner/.sm-woke` so `sm --host sandbox` waits for the restore before it reads its state.
  A failed wake revokes the new credential and the workspace stays asleep.
- **Stop.** A stop after a wake deletes the sleep backups; a stop while asleep keeps them.

## Not covered here

- **Runner tunnel reconnect.** The spike runs in idle mode against the preview Worker alone, so
  it shows the state the runner needs survives a sleep, not that the runner resumes its tunnel
  on the live hub. That check is M0-011b: Jacob runs it from his Mac with his owner session, by
  the steps on M0-011b in docs/ledger/STATUS.md.
- **Silent long tool calls.** A tool call that sends nothing for longer than the sleep time
  can still be put to sleep under it. The default sleep time is 10 minutes; a longer
  `sleep_after_ms` on start is the answer for such work.
