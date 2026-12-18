# Sandbox spike: backup, restore, image bump, snapshot (M0-010)

Run: sandbox-spike workflow run 50362794542 (2026-12-18, main 3488292), `cli spike
sandbox-fork --env preview --size-mb 1024 --instance standard-2`, on the preview Worker
`sm-workspace-preview` (docs/ops/preview-env.md). Full JSON: the run's job summary and its
`sandbox-fork` artifact.

| | |
|---|---|
| Instance | `standard-2` |
| Data | 1 GiB of random bytes plus a small tree (file, executable script, symlink), written into /workspace as the `harness` user; `du` 1.1G |
| Backup | `@cloudflare/sandbox` 1.0.3 DirectoryBackup to R2, format `tar+zstd/1` |
| Result | passed: every restore and the snapshot came back with the same content hash |

## Timings

| Step | ms | Bytes |
|---|---|---|
| Cold start of A | 25 501 | |
| Write 1 GiB as `harness` | 6 690 | |
| Backup of A's /workspace | 8 623 | 1 073 766 961 |
| Start B (same image) | 269 | |
| Restore into B's /workspace | 6 612 | |
| Start C (`workspace-next`, another image digest) | 1 293 | |
| Restore into C's /workspace | 5 297 | |
| Snapshot of A (beta) | 9 223 | 1 074 112 480 |
| Start S from the snapshot, to first answer | 21 853 | |

Random data does not compress, so the backup is the size of the data; a real workspace (source,
build output) will be smaller on the wire.

## What it shows

- **Backup and restore work on /workspace with its ownership.** The tree was written by
  `harness`, backed up and restored into a new sandbox's own /workspace; the hash covers file
  contents, the symlink target and the script's mode, and matched. The fallback directories
  (`/home/runner/spike-ws`, `/tmp/sm-restore`) were not needed.
- **A backup restores into a newer image.** C ran `workspace-next` (the same Dockerfile with
  another `IMAGE_REV`, so another digest) and took A's backup with the same hash. An image bump
  does not strand a workspace's files.
- **Snapshots (beta) work, but are slower to resume.** Taking one cost about the same as a
  backup; starting a sandbox from it took about 22 s to the first answer, against about 7 s for
  start plus restore. Backup and restore stays the way the Workspace DO persists and forks
  (docs/PLAN-v2-ade.md §4.3); snapshots are a later option for whole-machine state.
- **1 GiB moves in under 10 s either way** from a standard-2 sandbox, so the idle sleep of
  M0-011 (back up /workspace and the runner's state dir, then stop) is cheap enough to do on
  every sleep.

## Cleanup

The spike stopped A, B, C and S and deleted its backup; the workflow then deleted the preview
Worker and its container application. About 5 minutes of standard-2 container time, inside
Workers Paid's included allowance.
