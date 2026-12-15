# omp bridge line protocol (v1)

Ledger M7-006, plan rev 7 §4. When omp runs interactively (its own TUI in a Herdr pane),
`sm` does not drive it over ACP. The `@sprite-machine/omp-bridge` extension
(`packages/omp-bridge`) tees the session to `sm` instead, and `sm` maps it to TurnEvents
(`crates/runner/src/omp_bridge.rs`). Headless runs keep using `omp acp`; both paths feed the same
`AcpTurnMapper`, so the hub sees the same events either way (tested in
`crates/runner/tests/omp_bridge.rs`).

## Transport

- A unix socket whose path is in `SM_OMP_BRIDGE` when omp starts. Without it the extension does
  nothing, so it is safe to keep installed in `~/.omp/agent/extensions/`.
- UTF-8 JSON, one object per line (`\n`), both directions.
- If `sm` is not listening or goes away, the extension drops lines silently. The omp session
  never fails because of the bridge.

## omp → sm

Every line carries `"v": 1` and a `kind`. `sm` skips lines with another `v` or an unknown
`kind`, so the extension can add kinds without breaking an older `sm`.

| kind | fields | omp event | TurnEvents (via the ACP mapper) |
|---|---|---|---|
| `session` | `session_id`, `cwd?` | `session_start` | none (sets the session id) |
| `run_started` | `reason`, `prompt` | `before_agent_start` | `UserMessage` (author `local`), `RunStarted{prompt}` |
| `text_delta` | `message_id`, `delta` | `message_update` / `text_delta` | `TextMessageStart` once, `TextMessageContent` |
| `thinking_delta` | `message_id`, `delta` | `message_update` / `thinking_delta` | `ReasoningMessage*` |
| `message_end` | `message_id`, `role` | `message_end` (assistant) | none (the next message or tool call closes it) |
| `tool_start` | `tool_call_id`, `tool_name`, `args` | `tool_execution_start` | `ToolCallStart`, `ToolCallArgs` |
| `tool_end` | `tool_call_id`, `tool_name`, `is_error`, `result.content[]` | `tool_execution_end` | `ToolCallResult`, `ToolCallEnd` |
| `approval_requested` | `approval_id`, `tool_call_id`, `tool_name`, `reason?`, `prompt?`, `answerable` | `tool_approval_requested` | `Interrupt{approval}`, `RunFinished{interrupt}` when `answerable` |
| `approval_resolved` | `approval_id`, `approved`, `by` (`local` or `extension`) | `tool_approval_resolved` | `InterruptResolved` when `by` is `local`; then `RunStarted{resume}` |
| `run_finished` | `stop_reason` | `agent_end` (not `willContinue`) | `RunFinished` (`length` → `max_tokens`, `aborted` → cancelled) |
| `run_error` | `message` | `agent_end` with `stopReason: "error"` | `RunError{error, code: harness}` |
| `shutdown` | | `session_shutdown` | `RunError{harness_exited}` if a run is open |

Notes:

- `tool_end.result` carries only the text parts of omp's result, each cut at 16 KiB. omp's
  `details` (whole files, diffs) stays on the machine.
- An approval with `answerable: false` (omp provider safety checks, restricted folders) can only
  be answered in omp's own dialog, so it is not offered to the hub.
- Interrupt options: `allow_once` (omp `once`), `allow_always` (omp `session`, "Allow for this
  session"), `reject_once` (omp `deny`). The approval's title is omp's own prompt text.

## sm → omp

```json
{"kind": "resolve_approval", "approval_id": "<from approval_requested>", "answer": "once" | "session" | "deny"}
```

The extension calls `ctx.resolveToolApproval(approval_id, answer)` only for an approval that is
still open and answerable; anything else is ignored. omp then reports
`approval_resolved{by: "extension"}`, and `sm` resumes the run. If the person answers in omp first,
omp reports `by: "local"` and `sm` records `InterruptResolved` itself (resolved by `local`).

## Checks

- `packages/omp-bridge`: `bun test` (fake omp API, real unix socket).
- `crates/runner/tests/omp_bridge.rs`: line parsing, a run captured from real omp, approvals both
  ways, errors, and equality with the ACP path for a turn with an approval.
- `packages/omp-bridge/e2e/run.sh`: real omp (pinned in CI) with a scripted model, through the
  extension and `sm omp-bridge --listen`, must produce a complete run.

## In `sm rc`

`sm rc` listens on `<state dir>/omp.sock` (mode 0600) and logs `omp bridge: SM_OMP_BRIDGE=<path>`
at start. Each connection is one omp session:

- The first line must be `session`. `sm` opens a hub thread for it, id `th_omp_<session id>`
  (lowercase letters and digits, at most 64), title `omp · <cwd folder>`, agent `omp`, and marks
  it local, so the hub knows the terminal owns it.
- Every later line is mapped as above and sent up the runner's tunnel; the hub assigns `seq`.
- A hub approval answer for an open interrupt is written back as `resolve_approval`
  (`allow_once` → `once`, `allow_always` → `session`, anything else → `deny`). An answer for an
  unknown interrupt is refused with `unknown_interrupt`.
- A hub cancel is written back as `{"kind":"cancel"}`; the extension calls `ctx.abort()`
  when a turn is running.
- A hub prompt is refused with `unsupported`: the omp session runs in its own terminal, so it is
  prompted there.
- If the socket closes without `shutdown`, the open run ends with `harness_exited`.

`cargo run -p cli -- e2e omp` checks this against a local hub (`wrangler dev`).

`sm omp-bridge --listen <socket>` still exists for debugging: it prints the TurnEvents and
answers nothing.
