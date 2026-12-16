# Spec: `sm connect`, a command pipe through the hub (v1)

> Status: **normative** · SPEC-008 · ledger M7-008 (the ledger item calls it SPEC-007; that
> number was already taken by the trusted-devices close code in tunnel.md §3.8).
> Plan: `docs/PLAN-rev7-omp-herdr-nsh.md` §3 item 3 and D4. Tunnel: `docs/specs/tunnel.md`.
> Types: `crates/protocol/src/connect.rs` and the `exec_*` frames in
> `crates/protocol/src/tunnel/frame.rs`.

## 1. What it is for

Herdr reaches another machine by running a command that behaves like `ssh <host>`:

```
hc machine add --name box --via "sm connect box"
```

herdr-core then runs `sm connect box "<line>"` for every remote step (on unix it calls
`sh -c '<via> "$1"' sh <line>`). The lines it sends today are a login probe, `uname -sm`,
`id -u`, an install script that reads a binary on stdin, a version check, and the long-lived
`herdr-core connect`, which speaks herdr's protocol over stdin and stdout.

So `sm connect <machine> <line>` must do what `ssh <machine> <line>` does:

- run `<line>` with the remote machine's shell (`sh -c <line>`, in the user's home directory);
- pipe its own stdin to the remote process and the remote stdout and stderr back, byte for byte
  (binary safe, no terminal, no line editing);
- close the remote stdin when its own stdin ends;
- exit with the remote exit code (128 + n for a signal), or 255 when the pipe itself failed,
  like ssh.

The remote machine has no open port: the bytes travel over the runner's existing outbound
tunnel and through its Machine Durable Object.

## 2. Who may connect

Running a command on a machine is a shell on that machine. Three checks, all required:

1. **The target opts in.** A runner serves `exec_open` only when `sm rc --allow-connect` is
   given or `<state dir>/settings.json` says `"allow_connect": true`. Off by default. A runner
   that has it off answers `exec_error{code: "connect_off"}` and starts nothing.
2. **The caller is one of the same person's machines.** The caller authenticates with its own
   machine credential (`Bearer smm_...`, the one `sm login` stored). The hub accepts the
   connection only when the caller and the target are both live (not revoked) device machines
   of the **same org**, paired (approved) by the **same user**. Anything else is refused before
   the target hears of it.
3. **Both ends record it.** Every accepted connection writes one hub audit row
   (`machine.connect`, actor = the approving user and the caller's approving device, target =
   the target machine, detail = the caller machine's id and name). The line arrives later, in
   the socket's first frame, so the runner keeps it: it appends the caller, the line (cut to
   512 bytes) and the exit code to its audit log (`<state dir>/audit.jsonl`).

The line itself is not filtered: an allow-list would break herdr's install step, and the
opt-in already means "a shell for my own machines".

## 3. The client socket (`sm connect` ↔ hub)

- URL: `wss://<hub>/v1/connect/{target}`, where `{target}` is a machine id (`mch_...`) or a
  machine name in the caller's org. Subprotocol `sm.connect.v1`; any other: HTTP 426.
- Auth: `Authorization: Bearer <caller machine credential>` on the upgrade. Missing: HTTP 401.
  Wrong, revoked, another org, another user, no such target: HTTP 403 / 404 with the hub's
  JSON error body (`forbidden`, `not_found`). Never a credential in the URL.
- Every message is one UTF-8 JSON text frame, at most 1 MiB. Binary messages are a protocol
  error. `data` fields are standard base64 (with padding) of at most **32 KiB** of bytes.

Client → hub:

| Frame | When | Meaning |
| --- | --- | --- |
| `{"t":"open","line":"uname -sm"}` | first, once | Run `line` there. `line` is 1..=64 KiB of UTF-8. |
| `{"t":"in","data":"..."}` | after `open` | Bytes for the remote stdin (no need to wait for `opened`: frames keep their order). |
| `{"t":"eof"}` | once | The remote stdin is closed. |
| `{"t":"ack","bytes":N}` | any time | Cumulative count of output bytes (both fds) the client has written out. |

Hub → client:

| Frame | Meaning |
| --- | --- |
| `{"t":"opened"}` | The process started there. |
| `{"t":"out","fd":1,"data":"..."}` | Bytes from the remote stdout (`fd` 1) or stderr (`fd` 2). |
| `{"t":"ack","bytes":N}` | Cumulative count of stdin bytes the remote process has taken. |
| `{"t":"exit","code":0}` | The process ended; `code` as in §1. Last frame; the hub then closes. |
| `{"t":"error","code":"...","message":"..."}` | The pipe failed (§5). Last frame; the hub then closes. |

Closing the socket early kills the remote process.

**Flow control.** Each side keeps at most **512 KiB** of data it sent and the peer has not
acked. A sender with a full window waits for an `ack`. Receivers ack at least every 128 KiB
consumed. The hub forwards acks end to end and holds no data, so a slow reader slows the
process, never the Durable Object's memory.

## 4. The tunnel frames (hub ↔ runner)

Added to tunnel.md §3. They are **not sequenced** and not covered by `ack`/`nack`: a pipe
lives only as long as the tunnel connection it started on. Each carries the hub-chosen
`stream_id` (`cx_` + ULID).

| Frame | Direction | Fields |
| --- | --- | --- |
| `exec_open` | down | `stream_id`, `line`, `from` (`machine_id`, `machine_name`, `user_id`) |
| `exec_in` | down | `stream_id`, `data` |
| `exec_eof` | down | `stream_id` |
| `exec_kill` | down | `stream_id` (the client went away) |
| `exec_ack` | both | `stream_id`, `bytes` (cumulative, as in §3) |
| `exec_opened` | up | `stream_id` |
| `exec_out` | up | `stream_id`, `fd` (1 or 2), `data` |
| `exec_exit` | up | `stream_id`, `code` |
| `exec_error` | up | `stream_id`, `code`, `message` |

The hub maps them one to one onto the client frames of §3 (`exec_out` → `out`, and so on).

Runner rules:

- At most **8** live pipes; one more → `exec_error{too_many}`.
- `exec_open` for a `stream_id` already live → `exec_error{protocol}` for it, and the live one is
  left alone. Frames for an unknown `stream_id` are dropped.
- Spawn `sh -c <line>` with `cwd` = home, stdin/stdout/stderr piped, its own process group, and
  the runner's environment minus the runner's secrets (`SM_*` credential variables). Failure to
  spawn → `exec_error{spawn_failed}`.
- `exec_exit` is sent after both output streams reached end of file and the process was reaped.
- `exec_kill`, or the tunnel connection ending, kills the process group (`SIGTERM`, then
  `SIGKILL` after 2 s).

## 5. Error codes

| `code` | Sent by | Meaning |
| --- | --- | --- |
| `machine_offline` | hub | The target has no live tunnel. |
| `tunnel_lost` | hub | The target's tunnel dropped while the pipe was open. |
| `connect_off` | runner | The target has not turned `allow_connect` on (§2). |
| `too_many` | hub, runner | More than 8 pipes on the target. |
| `spawn_failed` | runner | The shell could not be started. |
| `protocol` | hub, runner | A frame broke this spec. |

`sm connect` prints the message on stderr as `sm connect: <message>` and exits 255.

## 6. Dev fixtures

With `DEV_FIXTURES=1`, `GET /v1/dev/connect/{target}?from={machine_id}` with `Bearer dev` skips
check 2 and the audit row (dev machines have no D1 rows); everything else is the same. The e2e
stack uses it.

## 7. Checks

- `cargo run -p cli -- e2e connect` (CI, linux job): a runner with `--allow-connect` under
  `wrangler dev --local`; output, stderr and exit codes come back, 2 MiB of every byte value goes
  through `cat` and back unchanged, herdr's "script on stdin to `sh -c`" shape works, a machine
  with no tunnel gives exit 255, and the runner's audit log holds the pipes. When `hc` is on
  `PATH` (or `SM_E2E_HC` names it), the check also adds the runner as a Herdr machine with
  `--via "cli e2e connect-via <hub> <machine>"` and lists its terminals.
- Unit tests: `protocol::connect` (client frame rules), the hub's connect authorization
  (`devices/tests.rs`), the DO driver's relay (`machines/tests.rs`) and the runner's pipes
  (`tunnel/pipes.rs`: opt-in, round trip, env scrub, kill of the process group, limits).
