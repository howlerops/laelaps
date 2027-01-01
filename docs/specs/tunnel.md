# Spec: the runner ↔ hub tunnel (v1)

> Status: **normative** · SPEC-002 · written by the ledger leader before fan-out.
> Plan: `docs/PLAN-v2-ade.md` §1 (Runner/sidecar → hub row), §4.1, §4.10 (Connection, Sleep and disconnects).
> Payload format: `docs/specs/turn-event.md`. Types: `crates/protocol/src/tunnel/` (M2B-001 implements this spec;
> MVP-000 implements the subset the tracer needs). Workers implement this spec; they never change it.

## 1. Shape

- Every runner (`sm` on a laptop in `local` mode, or inside a Cloudflare Sandbox in `sandbox`
  mode) keeps **one outbound WebSocket** to its **Machine Durable Object** on the hub. The
  runner never listens on a port.
- **Up** (runner → hub): TurnEvent envelopes, thread registrations, command results.
  **Down** (hub → runner): commands (prompt, approval, dispatch, cancel).
- Each direction is an ordered stream with its own **frame `seq`** and cumulative **`ack`**,
  which gives exactly-once delivery across reconnects (§4). Envelope `seq` (per thread,
  assigned by the Thread DO) is a different number and never appears in tunnel bookkeeping.

```
runner                                   Machine DO (hub)                       Thread DO
  │── WSS GET /v1/machines/{id}/tunnel ──▶│  (Authorization: Bearer <machine credential>)
  │── hello ─────────────────────────────▶│
  │◀──────────────────────────── welcome ─│
  │── event(seq=7) ──────────────────────▶│── append(envelope) ──────────────────▶│ assigns envelope seq
  │◀──────────────────────────── ack(7) ──│◀─────────────────────────── ok ───────│
  │◀──────────────── command(seq=3) ──────│  (queued while the runner was offline)
  │── ack(3) ────────────────────────────▶│
```

## 2. Connection and auth

- URL: `wss://<hub>/v1/machines/{machine_id}/tunnel`. Subprotocol `sm.tunnel.v1`
  (`Sec-WebSocket-Protocol`). The hub refuses any other subprotocol with HTTP 426.
- Auth: `Authorization: Bearer <machine credential>` on the upgrade request. **Never** in the
  URL or in a frame. Local runners get the credential from pairing (M2B-005) and keep it in the
  OS keychain; sandbox runners get a short-lived one in env at start (rotated per start) and
  keep it in memory only (plan §4.1, §4.8).
- The Machine DO accepts at most **one** tunnel per machine. A new authenticated connection
  supersedes the old one: the hub sends `close{code: "superseded"}` on the old socket first.
- The hub uses the **hibernatable WebSocket API**. Heartbeats use the literal strings in §3.7
  so the DO can answer them with `setWebSocketAutoResponse` without waking.
- Every frame is one UTF-8 JSON text message, at most **1 MiB**. Binary messages are a
  protocol error.

## 3. Frames

Every frame is an object with a `t` (type) field. Field names are `snake_case`.
Sequenced frames (`event`, `thread_open`, `thread_close`, `command_result`, `interrupt_answer`, `prompt_submit`, `audit` up; `command` down) carry
`seq`; the rest do not.

| Frame            | Direction | Sequenced | Purpose                                                     |
| ---------------- | --------- | --------- | ----------------------------------------------------------- |
| `hello`          | up        | no        | First frame after connect: identity, resume token, cursors. |
| `welcome`        | down      | no        | Hub's answer to `hello`: new resume token, cursors.         |
| `event`          | up        | yes       | One TurnEvent envelope.                                     |
| `thread_open`    | up        | yes       | Registers a thread started on the runner (TUI, `/rc`).      |
| `thread_close`   | up        | yes       | The local session of a `thread_open` stopped sharing or ended; the thread leaves the list. |
| `command_result` | up        | yes       | Outcome of a command that the runner could not apply.       |
| `interrupt_answer` | up      | yes       | An interrupt answer typed on the runner (TUI); the hub arbitrates it. |
| `interrupt_answer_result` | down | no     | The hub's verdict on one `interrupt_answer`.                |
| `prompt_submit`  | up        | yes       | A prompt typed on the runner (TUI) in a shared session; the hub queues it. |
| `audit`          | up        | yes       | One entry of the runner's own audit log (trust, refused dispatch, `sm connect`); the hub appends it to the org's audit log. |
| `command`        | down      | yes       | prompt, approval, dispatch, cancel.                         |
| `ack`            | both      | no        | Cumulative ack of the peer's stream.                        |
| `nack`           | down      | no        | The hub rejected one up frame (it still counts as acked).   |
| `presence`       | up        | no        | Runner-reported presence hint (going to sleep, busy).       |
| `ping` / `pong`  | both      | no        | Heartbeat.                                                  |
| `close`          | both      | no        | Reason for closing, sent just before the WebSocket close.   |
| `exec_open`, `exec_in`, `exec_eof`, `exec_kill`, `exec_ack` | down | no | One `sm connect` pipe: open it, its stdin, its end, kill it, flow control (SPEC-008, [connect.md](connect.md) §4). |
| `exec_opened`, `exec_out`, `exec_ack`, `exec_exit`, `exec_error` | up | no | The pipe's answer: started, stdout or stderr, flow control, exit code, refusal (SPEC-008). |
| `relay_request`, `relay_cancel` | down | no | One HTTP request to an agent on the runner's network, at a URL the runner lists; or its cancel (M2B-018, §3.9). |
| `relay_head`, `relay_body`, `relay_end`, `relay_error` | up | no | The answer: status and headers, body chunks, the end, or a refusal (M2B-018, §3.9). |

### 3.1 `hello` (up, first frame)

```json
{
  "t": "hello",
  "proto": 1,
  "machine_id": "mch_01JBW3K8Q2",
  "runner_version": "0.3.0",
  "resume_token": "rt_01JBW4ZK1Y.9f2c",
  "last_down_seq": 41,
  "capabilities": {
    "host_mode": "local",
    "harnesses": ["claude", "opencode"],
    "max_sessions": 32,
    "spawn": ["same_dir", "worktree"],
    "features": ["checkpoints.shadow_git", "terminals", "attachments"]
  }
}
```

- `resume_token`: the token from the last `welcome`, or `null` on first connect / after the
  runner lost its state.
- `last_down_seq`: the highest command `seq` the runner has **durably processed** (0 if none).
- `capabilities.features` carries `workspace_here` when a dispatch may name `.` as its workspace: the
  folder the runner was started in (IDEA-005). `sm rc` adds `teumi:<x.y.z>`, the version its Teumi says
  it is, when it has one.
- `capabilities.features` carries `reads_files` when a PDF in a prompt gets a text file beside it with
  its words page by page, and a picture too large for an agent is made smaller (IDEA-021).
- `capabilities.features` carries `steers` when the runner knows the `steer` command (§3.5). Whether
  the agent of a task can take one is only known when it is asked.
- `capabilities.features` carries `picks` when `session_config` (§3.5) decides whether the runner
  still answers permission questions itself, and what it sets holds after a restart. A client offers
  the mode, model and effort of a running session only then: an older runner in `bypassPermissions`
  shows the agent's `default` and goes on answering.
- `capabilities.features` carries `child_dispatch` when the runner takes `dispatch.parent_thread_id`,
  the thread that delegated this one. The hub leaves the field out for any other runner, which would
  refuse it. A sandbox runner opens no pull request for a child's run: the parent's task does.
- `capabilities.features` carries `dispatch_again` when the runner takes `dispatch.again`: `true` on
  the dispatch the hub sends for a thread's next message after the runner process changed. A runner
  with no record of the thread (a computer brought back with only its files) refuses it with
  `unknown_thread` and starts no agent, and the hub sends the message once more with the earlier
  turns as a marked note. The hub leaves the field out for any other runner.
- `capabilities.features` carries `launch_branch` when a sandbox runner can be started ahead of its task
  (M7-020): at the first `dispatch` or `prompt` it looks for the file `launch-branch` in its state
  folder, which the hub writes with the task's work branch, puts the clones on that branch from the
  newest commit, and only then starts the agent. The hub gives a task no early workspace whose runner
  doesn't say so.
- `capabilities.features` carries `permission_mode:<mode>` (`plan`, `default`, `acceptEdits` or
  `bypassPermissions`): the machine's **local** permission mode (`sm rc --permission-mode`),
  the loosest mode a remote request can get (see `dispatch`). Absent means the runner did not say.
- `capabilities.relays`, optional: the agent URLs on the runner's own network that it will
  fetch for the hub (M2B-018, §3.9), as `sm relay add` saved them. At most 16. Absent or empty
  means it relays nothing.
- The runner sends nothing else until it receives `welcome`. If no `welcome` arrives within
  10 s it closes and reconnects with backoff.

### 3.2 `welcome` (down)

```json
{
  "t": "welcome",
  "proto": 1,
  "resumed": true,
  "resume_token": "rt_01JBW51M3C.a7d0",
  "last_up_seq": 118,
  "heartbeat_ms": 20000,
  "max_inflight": 256
}
```

- `resumed: true`: the token matched; both streams continue (§4.3).
  `resumed: false`: a fresh stream (§4.4).
- `last_up_seq`: the highest up `seq` the hub has durably processed on this stream.
- The hub then resends every queued command with `seq > last_down_seq`, in order.
  The runner resends every outbox frame with `seq > last_up_seq`, in order.

### 3.3 `event` (up)

```json
{
  "t": "event",
  "seq": 119,
  "event_id": "evt_01JBW52A0F",
  "envelope": {
    "v": 1,
    "seq": 0,
    "thread_id": "th_1",
    "task_id": "tk_1",
    "run_id": "run_1",
    "ts": "2026-10-27T22:00:03.000Z",
    "event": {
      "type": "TextMessageContent",
      "message_id": "msg_a1",
      "delta": "Adding the route now."
    }
  }
}
```

- `event_id`: a ULID the runner assigns once, when it writes the frame to its outbox; it never
  changes on retransmit. It is the dedupe key on fresh streams (§4.4).
- `envelope.seq` is `0`; the Thread DO assigns the real one.

### 3.4 `thread_open` (up)

A local session started on the runner (TUI, `/rc`, desktop app, auto-connect) registers its
thread so phones see it. Threads created by a `dispatch` command need no `thread_open`.

```json
{
  "t": "thread_open",
  "seq": 120,
  "event_id": "evt_01JBW52B7H",
  "thread_id": "th_01JBW52B6Z",
  "title": "fix flaky test",
  "agent": "claude",
  "workspace": { "path": "/Users/me/src/app", "branch": "main" }
}
```

`running_task` (optional): the `task_id` of a task the runner is **already running** when it
registers the thread, one it started itself before `/rc` (the TUI's offline turns). The Thread DO
counts that task as running from the moment the thread exists, so a prompt that arrives before
the runner's earlier events do waits in the pending queue (§3.5) instead of starting and being
sent down to an agent that is busy. The runner's `UserMessage` for the task fills in the record
and its `RunFinished{success}` / `RunError` ends it, as for any task; the hub sends no `prompt`
command for it. A `running_task` that is not a valid id is `nack{invalid_envelope}`. Omit it when
the agent is idle.

### 3.4a `thread_close` (up)

The local session that registered a thread with `thread_open` stopped sharing (`/rc` off, the
desktop app's toggle) or ended (the TUI quit, the embedded runner stopped). The thread stays on
the hub, hosted by this machine, with all its history; it is left out of `GET /v1/threads`
unless the query has `detached=true` (client-api.md §5.2).

```json
{ "t": "thread_close", "seq": 121, "event_id": "evt_01JBW52C1Q", "thread_id": "th_01JBW52B6Z" }
```

A later `thread_open` for the same thread (the session shares again) lists it again; the hub
keeps the thread's title and history and applies only `running_task`. After `thread_close` the
runner treats the thread as not opened: its events are refused until that `thread_open`. A
`thread_close` for a thread this machine does not host is `nack{forbidden}`. Threads created by
a `dispatch` are never closed this way.

### 3.5 `command` (down)

```json
{
  "t": "command",
  "seq": 42,
  "idempotency_key": "idk_01JBW5A1QX",
  "issued_at": "2026-10-27T22:01:00.000Z",
  "command": { "kind": "prompt", "...": "per kind, below" }
}
```

`idempotency_key` is the key the **client** sent with its HTTP request (prompt, approval,
cancel, dispatch), so a client retry, a hub retry and a tunnel retransmit all collapse to
one effect. The runner records processed keys in its store for **7 days** and ignores a
command whose key it has already processed (it still acks the frame).

**`prompt`**: start a task in an existing thread. The hub owns the pending-task queue and
sends the next `prompt` only after the thread's running task has ended. The hub has already
appended the task's `UserMessage` (client-api.md §6), so the runner starts with `RunStarted{prompt}`
and does not emit `UserMessage` for `prompt` or `dispatch` commands.

```json
{
  "kind": "prompt",
  "thread_id": "th_1",
  "task_id": "tk_2",
  "message_id": "msg_u2",
  "parts": [
    { "type": "text", "text": "Now add a test" },
    {
      "type": "file",
      "name": "log.txt",
      "mime_type": "text/plain",
      "url": "https://hub.example/att/a2?sig=x",
      "size": 812
    }
  ],
  "author": { "kind": "user", "id": "usr_1", "device_id": "dev_phone" }
}
```

**`approval`**: the accepted (first) answer to an interrupt. The hub has already emitted
`InterruptResolved`; the runner answers ACP (`RequestPermissionOutcome` / elicitation
response) and emits the resume `RunStarted`.

```json
{
  "kind": "approval",
  "thread_id": "th_1",
  "task_id": "tk_1",
  "interrupt_id": "int_1",
  "outcome": { "type": "selected", "option_id": "allow" },
  "resolved_by": { "kind": "user", "id": "usr_1", "device_id": "dev_phone" }
}
```

`outcome` is exactly the union of `InterruptResolved.outcome` (turn-event.md §4.5), minus
`expired` (expiry is decided by the runner, never sent down):

| Interrupt kind | `outcome`                                  | Runner answers ACP with                                       |
| -------------- | ------------------------------------------ | ------------------------------------------------------------- |
| `approval`     | `{"type":"selected","option_id":"allow"}`  | `RequestPermissionOutcome::Selected{optionId}`                |
| `form`         | `{"type":"submitted","data":{"name":"x"}}` | elicitation response `{"action":"accept","content":data}`     |
| `form`, `auth` | `{"type":"declined"}`                      | elicitation response `{"action":"decline"}`                   |
| any            | `{"type":"cancelled"}`                     | `RequestPermissionOutcome::Cancelled` / `{"action":"cancel"}` |

A runner that receives an outcome that does not fit the interrupt's kind (for example
`submitted` for an approval) answers ACP `cancelled` and replies `command_result{ok:false,
code:"invalid"}`.

**`dispatch`**: start a new thread on this machine (`sm rc` server mode, plan §4.10).

```json
{
  "kind": "dispatch",
  "thread_id": "th_01JBW5C0D4",
  "task_id": "tk_01JBW5C0D5",
  "agent": "claude",
  "workspace": { "path": "/Users/me/src/app", "spawn": "worktree" },
  "permission_mode": "default",
  "message_id": "msg_u9",
  "parts": [{ "type": "text", "text": "Upgrade axum to 0.8" }],
  "author": { "kind": "user", "id": "usr_1", "device_id": "dev_phone" }
}
```

**Permission mode cap** (plan §4.10, "the local permission mode applies"). `permission_mode`
is a request. Modes are ordered from strictest to loosest: `plan` < `default` < `acceptEdits` <
`bypassPermissions`. The runner applies the requested mode only if it is the **same or stricter**
than its local mode; otherwise (looser, or not a known mode) its local mode applies. The session
runs in that effective mode from before the first prompt (ACP `session/set_mode`) and reports it
as `StateDelta{session}` `current_mode_id`, like any mode change. The dispatch does not fail
because it was capped. A runner reopening an idle-closed session keeps the thread's effective
mode (recorded when the session started), capped again by its local mode; a thread with no
record uses the local mode.

MCP servers for the thread's ACP session (`session/new`, `session/resume`, `session/load`) are
**not** carried by `dispatch` (SPEC-004): until loadouts (plan §4.6, M5) they come from the
runner's local configuration (a default list plus per-thread entries). A later revision adds a
loadout reference to `dispatch`; credentials never travel in commands.

**`fleet_token`** (optional, on `prompt` and `dispatch`; M5-014c). A token the hub mints as it
sends the command, for its own fleet MCP endpoint (`POST <hub>/mcp/fleet`, fleet-mcp). It is not
a provider or account credential: it is signed with the hub's `FLEET_TOKEN_KEY`, names only the
org, the thread and (for `dispatch`) the agent, carries no task, depth or budget, and lasts 7
days. The hub reads the task running now, the thread's depth and what is left of its budget when
the token is used, so it can only speak for that thread's own work. The hub mints a fresh one
each time it sends the command, replays included. The runner keeps the newest token per thread
and offers the harness an http MCP server named `fleet` with `Authorization: Bearer <token>`
whenever it opens the thread's session, if the agent advertises http MCP servers; it replaces a
local server of the same name. The runner keeps it in memory only; the hub adds it to the frame
as it goes out and never stores it in the outbox. Absent when the hub has no fleet key.

**`cancel`**: cancel the running task (ACP `session/cancel`; open permissions answered
`cancelled`). The runner emits `InterruptResolved{cancelled}` for open interrupts and
`RunError{cancelled}`.

```json
{ "kind": "cancel", "thread_id": "th_1", "task_id": "tk_1" }
```

**`session_config`**: change the thread's ACP session mode and/or a config option (ACP
`session/set_mode`, `session/set_config_option`). Allowed while the thread is idle or running;
the runner applies it immediately and the change shows up as `StateDelta{session}` (the agent's
`current_mode_update` / `config_option_update`). At least one of `mode_id` / `config` is set.

```json
{
  "kind": "session_config",
  "thread_id": "th_1",
  "mode_id": "plan",
  "config": { "id": "model", "value": "opus" }
}
```

An unknown `mode_id` or option id → `command_result{ok:false, code:"invalid"}`.

With the feature `picks`:

- `bypassPermissions` is the runner's own mode: the agent is put in `default`, so it asks, and the
  runner answers all but a write to an instruction file. The session state says `bypassPermissions`
  for as long as that holds. Any other mode ends it at once: the next question goes to the person.
- The permission mode cap of `dispatch` holds here too. The state lists only the modes the machine
  allows, and a looser one is refused with `invalid`. An agent's mode told as a config option (ACP
  category `mode`) is the same change under the same rules, and is not listed twice.
  An agent with none called `default` may always go back to the mode its session began in, which is
  also where `bypassPermissions` puts it.
- What was picked is kept with the session and set again on each session the runner attaches later
  (a restart, a wake). An option the agent no longer takes is left at the agent's own.

**`steer`**: one more message for the agent while `task_id` runs, instead of after it. `parts` are
text only.

```json
{
  "kind": "steer",
  "thread_id": "th_1",
  "task_id": "tk_1",
  "message_id": "msg_u3",
  "parts": [{ "type": "text", "text": "Use tabs, not spaces" }],
  "author": { "kind": "user", "id": "usr_1", "device_id": "dev_phone" }
}
```

The runner hands it to an agent whose `initialize` says `com.howlerops.teumi/steer: true` in the
`_meta` of its `agentCapabilities` (Teumi, docs/CONFIG.md there), as `_com.howlerops.teumi/steer`.
It starts no agent and no task. Every steer gets one answer:

- `Custom{steer_delivered}` (turn-event.md §4.8), always before the end of its task: the running
  prompt has the message. It must not be sent again.
- `command_result{ok:false}`: the agent does not have it, so it waits for its turn like any pending
  message. The task goes on. `unsupported` is "not yet": the runner, the agent or this kind of
  session cannot take a message while it works, or the message has files. `invalid`: the task ended
  first, or the message is empty or too long. `unknown_thread`: nothing runs in the thread here.

The agent may answer long after the command, when it next looks for messages; the runner acks the
command at once. The agent gets a thread's steers in the order of their commands. A task that ends
with neither answer (the steer came too late for it, or the runner stopped) did not get the message,
and it waits for its turn too; a `command_result` may still follow the end. When the agent has not
said by the end of its prompt, the runner waits 2 s more and then answers `invalid`, as it does when
the agent dies before it says: only then can an agent have read a message that is given back.

Unknown `kind`: the runner replies `command_result{ok: false, code: "unsupported"}`.

### 3.6 `command_result` (up)

Sent only when a command **cannot** be applied (success shows up as TurnEvents). It ends the task of
a `prompt` or `dispatch`, and of no other command:

```json
{
  "t": "command_result",
  "seq": 121,
  "event_id": "evt_01JBW5D2N1",
  "idempotency_key": "idk_01JBW5A1QX",
  "ok": false,
  "code": "capacity",
  "message": "32 sessions already running"
}
```

Codes: `capacity`, `unknown_thread`, `unknown_interrupt`, `workspace_untrusted`,
`harness_missing`, `unsupported`, `invalid`.

### 3.6a `interrupt_answer` (up) and `interrupt_answer_result` (down)

An answer typed on the runner itself (the `sm` TUI) is **not** an `event`. The runner does not
write `InterruptResolved` to its own log or to the agent first; it sends the answer up and
waits for the hub, so a phone and the terminal race under one rule.

```json
{
  "t": "interrupt_answer",
  "seq": 122,
  "event_id": "evt_01JBW5E0A9",
  "thread_id": "th_1",
  "interrupt_id": "int_1",
  "answer_id": "ans_01JBW5E0A8",
  "outcome": { "type": "selected", "option_id": "allow" }
}
```

- `outcome` is the `approval` command's union (§3.5): `selected`, `submitted`, `declined`,
  `cancelled`. `answer_id` is chosen by the runner, unique per answer attempt; it correlates
  the reply and is the hub's idempotency key for the answer.
- The Machine DO checks the thread is hosted by this machine (else `nack{forbidden}`) and
  passes the answer to the Thread DO, which resolves it **exactly as it resolves
  `POST /v1/threads/{id}/interrupts/{interrupt_id}`**: the same first-answer-wins rule, the same
  checks (unknown interrupt, expired, an outcome the interrupt does not allow), with the
  actor being the machine's local user (`{kind: "user", id: "local:<machine_id>", name:
  "terminal", device_id: <machine_id>}`). If the answer wins, the Thread DO appends
  `InterruptResolved` and queues the `approval` command for the runner **the same way it does
  for a phone's answer**, so the agent always runs the answer the hub's log names.
- The Machine DO answers every `interrupt_answer` it processes with one down frame:

```json
{
  "t": "interrupt_answer_result",
  "answer_id": "ans_01JBW5E0A8",
  "status": "already_resolved",
  "resolved_by": { "kind": "user", "id": "usr_1", "device_id": "dev_phone" },
  "message": "this interrupt was already answered"
}
```

  `status` is `accepted` (this answer won; `resolved_by` is the local user), `already_resolved`
  (another answer won first; `resolved_by` names it; this is the typed refusal, the equivalent
  of the phone route's `409`), or `rejected` (`404` unknown interrupt, `410` expired, `400`
  not allowed; `message` says which). `resolved_by` is absent for `rejected`.
- The result is not sequenced: it is a prompt for the person at the keyboard, not state. It is
  made reliable by sending the answer again: on every new connection, before the outbox is
  resent, the runner queues again each answer still waiting for a verdict whose frame the hub
  already processed (a new frame, so a new `seq` and `event_id`, with the **same
  `answer_id`**). An answer still in the outbox is simply resent with it. The Machine DO passes
  every `interrupt_answer` it processes to the Thread DO, a retransmit of a seen `event_id`
  included, and the Thread DO's idempotency record for the `answer_id` (24 h) replays the first
  verdict: nothing is resolved twice and the runner gets its result. A runner that gives up
  waiting (its own timeout) treats the answer as **not accepted** and shows the interrupt as
  still open; the log catches up through the `approval` command (§3.5), which is the only way
  an answer reaches the agent while the session is shared. A runner
  that gets `already_resolved` shows "already answered", applies nothing, and runs the
  phone's choice when its `approval` command arrives.
- **Offline TUI.** A session that is not registered with a hub (no tunnel; `/rc` never ran or
  was turned off) keeps the local rule: the first answer to reach the runner's own log wins,
  and nothing is sent up. This is the only case in which the runner decides an answer itself.

### 3.6b `prompt_submit` (up)

A prompt typed on the runner itself (the `sm` TUI) in a **shared** session is not sent to the
agent by the runner. It goes up, the Thread DO queues it exactly like a phone's prompt, and it
comes back down as a `prompt` command (§3.5) when its turn in the queue comes. The hub alone
orders local and phone prompts; the runner needs no timing window and never races a phone
prompt for the bridge.

```json
{
  "t": "prompt_submit",
  "seq": 123,
  "event_id": "evt_01JBW5F7K2",
  "thread_id": "th_1",
  "task_id": "tk_loc3",
  "message_id": "msg_loc3",
  "parts": [{ "type": "text", "text": "and run the tests" }]
}
```

- `task_id` and `message_id` are chosen by the runner (unique in the thread), so the `prompt`
  command that comes back can be matched to the line typed. `parts` is the `prompt` command's
  union (§3.5) and must not be empty.
- The Machine DO checks the thread is hosted by this machine (else `nack{forbidden}`) and
  passes it to the Thread DO, which handles it **exactly as it handles
  `POST /v1/threads/{id}/prompts`**: if no task runs it starts the task (appends `UserMessage`,
  queues the `prompt` command), otherwise it adds the task to the pending queue
  (`/pending_tasks`) behind the prompts queued before it. The author is the machine's local
  user (`{kind: "user", id: "local:<machine_id>", name: "terminal", device_id: <machine_id>}`,
  as in §3.6a). The idempotency key is the `task_id`, so a retransmit (same `event_id`, or a
  fresh stream that sends it again) queues one task, never two.
- A prompt the Thread DO refuses (empty `parts`, a `task_id` already used) is `nack{invalid_envelope}`;
  it counts as an ack (§3.7) and the line is not queued.
- The runner does **not** write the line's `UserMessage` to its own log or hand it to the bridge.
  Until the hub's `prompt` command arrives (in queue order) the line is not part of the
  transcript; the `prompt` command is the only way it reaches the agent while the session is
  shared. Frames are sequenced on the same up stream as events and answers, so lines typed in
  order are queued in order.
- **Offline TUI.** A session that is not registered with a hub keeps sending its lines straight
  to the bridge, one at a time, as before. This is the only case in which the runner decides
  when its own prompt runs.

### 3.6c `audit` (up)

Decided in M2B-008c. The runner records some decisions only it can make: a workspace trusted,
declined or untrusted, a dispatch it refused because the workspace is not trusted, an
`sm connect` pipe opened, ended or failed to start. They are written to its local
`<state dir>/audit.jsonl` (the record of last resort, kept even with no hub) and, when the
machine is logged in, also sent up as one `audit` frame each:

```json
{ "t": "audit", "seq": 130, "event_id": "evt_01JBW58A2K",
  "action": "trust_declined", "at": "2026-12-16T05:20:01.123Z",
  "thread_id": null,
  "detail": { "dir": "/home/pat/src/app", "by": "prompt" } }
```

Why a frame of its own and not a TurnEvent: these entries are about the machine, not about one
thread. A trust question is asked before any thread exists, a pipe has no thread, and a refused
dispatch's thread may never have been accepted. TurnEvents are thread-scoped and appear in the
thread's history for every reader of it (turn-event.md §2); audit rows are read by org owners
only. The frame is sequenced, so an entry made while offline waits in the outbox (§5) and
reaches the hub exactly once (§4); `event_id` dedupes a retransmit on a fresh stream.

- `action` is one of `trust_granted`, `trust_declined`, `trust_removed`, `dispatch_refused`,
  `connect_open`, `connect_exit`, `connect_refused`, `spawn_failed`, `relay_approved`,
  `relay_removed`, `relay_refused`. Any other value is
  `nack{invalid_envelope}`, so a new action is a spec change here first.
- `at` is the runner's clock (informational; the hub stamps its own `created_at`).
- `thread_id`, optional: the thread the entry is about (a refused dispatch). It need not be
  hosted by this machine, and is not checked against §6 rule 2.
- `detail` is a JSON object of at most 4 KiB serialized; larger is `nack{too_large}`. The runner
  cuts `sm connect` command lines to its own limit before it records them.

The Machine DO appends one row to `audit_log` per accepted frame: `org_id` of the machine,
`actor_user_id` the user who paired the machine (`null` before one was recorded),
`actor_device_id` `null` (a machine is not a device), `action` prefixed `runner.`
(`runner.trust_declined`), `target_kind` `thread` when `thread_id` is set and `machine`
otherwise, `target_id` that id, `request_id` the frame's `event_id`, and `detail_json` the
detail with `machine_id` and the runner's `at` added, redacted by the hub's audit writer like
any other row. Owners read them with the other audit rows. There is no reply frame;
the `ack` covers it. The runner never learns whether a row was stored beyond that ack, and
keeps its local file either way.

The machine identity and the org come from the socket's credential, never from the frame.

### 3.7 `ack`, `nack`, `presence`, `ping` / `pong`

```json
{ "t": "ack", "seq": 119 }
```

Cumulative: "I have durably processed every frame of your stream up to `seq`". Either side
sends it at least every **50 frames or 200 ms** while frames are unacked, and immediately
after a `welcome` resend completes.

```json
{
  "t": "nack",
  "seq": 119,
  "code": "invalid_sequence",
  "message": "TextMessageContent before TextMessageStart for msg_a1"
}
```

The hub rejected the up frame (`invalid_envelope`, `invalid_sequence` per turn-event.md §5,
`forbidden` = thread not hosted by this machine, `too_large`). A nack **counts as an ack**
for that seq, so one bad frame cannot wedge the stream. The runner logs it, drops the frame
from its outbox, and fails the affected task locally (`RunError{error, code: "protocol"}`
is then emitted as a new frame).

```json
{ "t": "presence", "state": "asleep", "reason": "os_sleep" }
```

Best-effort hint before the OS sleeps (`asleep`) or when the runner is full (`busy`). The
Machine DO's presence is otherwise derived from the socket: connected → `online`; socket
lost after an `asleep` hint → `asleep`; socket lost without one, or no heartbeat for
3 × `heartbeat_ms` → `offline`. Presence changes are published as `Presence` TurnEvents.

Heartbeat frames are **exact literal strings** (so the DO can auto-respond while hibernated):

```
{"t":"ping"}
{"t":"pong"}
```

The runner sends `{"t":"ping"}` every `heartbeat_ms`; the hub answers `{"t":"pong"}`. If the
runner sees no traffic for 3 × `heartbeat_ms`, it closes and reconnects. The runner also
reconnects at once when it detects a wall-clock jump larger than 2 × `heartbeat_ms` (OS
sleep/wake).


### 3.7a `keep_alive` (sandbox runners)

```
{"t":"keep_alive"}
```

Runner → hub, not sequenced, not acked, no fields (M1A-010). A runner whose `hello` says
`host_mode: "sandbox"` sends it after each heartbeat `ping` while work is going on that no
frame shows: a run open on any thread (`RunStarted` sent, `RunFinished` or `RunError` not yet)
or an `Interrupt` not yet resolved, until its `expires_at` and for at most the approval TTL
(10 minutes). Unlike `ping`, which the hub answers without waking the Machine DO, it reaches the
DO's code, and the DO touches the machine's Workspace DO (throttled to one touch per 30 s) so the
sandbox does not go to sleep under a long tool call or a pending approval. Local runners never
send it; a hub without a workspace for the machine ignores it.

### 3.8 `close`

```json
{
  "t": "close",
  "code": "superseded",
  "message": "a newer connection for this machine was accepted"
}
```

Sent just before the WebSocket close frame. The WebSocket close code is 4000 + the number below.

| `code`                | WS   | Sender | Runner behaviour                                                             |
| --------------------- | ---- | ------ | ---------------------------------------------------------------------------- |
| `normal`              | 4000 | both   | Do not reconnect (runner shutting down / machine deleted).                   |
| `superseded`          | 4001 | hub    | Do not reconnect (another instance of this machine connected).               |
| `auth_invalid`        | 4002 | hub    | Do not reconnect; re-pair (`sm login`) or wait for a new sandbox start.      |
| `auth_revoked`        | 4003 | hub    | Do not reconnect; the machine was revoked from the app. Wipe the credential. |
| `version_unsupported` | 4004 | hub    | Do not reconnect; tell the user to update `sm`.                              |
| `protocol_error`      | 4005 | both   | Reconnect with backoff.                                                      |
| `heartbeat_timeout`   | 4006 | both   | Reconnect with backoff.                                                      |
| `server_restart`      | 4007 | hub    | Reconnect with backoff (no penalty: start at the minimum delay).             |
| `going_to_sleep`      | 4008 | runner | (Runner → hub) presence becomes `asleep`.                                    |
| `device_untrusted`    | 4009 | hub    | Keep the credential; reconnect with backoff. The org requires trusted devices and this machine is not vouched for (SPEC-007). |

Any close without a `close` frame (network loss) is treated like `heartbeat_timeout`.

**SPEC-007 (`device_untrusted`)**: when an org turns `require_trusted_devices` on, the hub closes
the live tunnels of machines that are not vouched for with `device_untrusted`, without revoking
them. While the setting stays on, the upgrade of such a machine is refused with HTTP `403` and the
JSON error code `device_untrusted` (not `401`, which means a missing or bad credential). The
runner keeps its credential in both cases, says once that the machine must be vouched for (or
the setting turned off), and retries with the normal backoff; it connects again as soon as the
hub lets it.
**Backoff**: exponential from 500 ms, factor 2, cap 30 s, full jitter; reset after a
connection has stayed up for 60 s.

### 3.9 Relay frames (M2B-018)

An agent that runs on the user's own network (a LAN address the Worker can never reach) can
still be an org agent: the runner on that network fetches it for the hub. The machine owner
approves each agent URL on the machine itself with `sm relay add <url>` (saved in
`<state dir>/relays.json`, audited `relay_approved`; `sm relay remove` audits `relay_removed`).
The list goes up in `hello` (`capabilities.relays`, §3.1) and is mirrored to D1 with the other
capabilities, so it changes when the runner restarts. An admin then registers the agent with
`via_machine_id` (client-api.md §5.16).

```json
{ "t": "relay_request", "request_id": "rly_01JBW6Q1", "method": "GET",
  "url": "http://10.0.0.5:8080/a2a/.well-known/agent-card.json",
  "headers": [["accept", "application/json"]], "body": null,
  "timeout_ms": 5000, "max_bytes": 65536 }
{ "t": "relay_head", "request_id": "rly_01JBW6Q1", "status": 200,
  "headers": [["content-type", "application/json"]] }
{ "t": "relay_body", "request_id": "rly_01JBW6Q1", "data": "eyJuYW1lIjoi..." }
{ "t": "relay_end", "request_id": "rly_01JBW6Q1" }
{ "t": "relay_error", "request_id": "rly_01JBW6Q1", "code": "not_listed", "message": "..." }
{ "t": "relay_cancel", "request_id": "rly_01JBW6Q1" }
```

- Not sequenced: a relay that loses its tunnel fails (`tunnel_lost`) and the caller retries.
- `method` is `GET` or `POST`. `body` and `data` are standard base64. A request body is at most
  256 KiB, a body chunk at most 32 KiB, `timeout_ms` at most 600000, the answer at most
  `max_bytes` (and 8 MiB). At most 16 relays are live per machine.
- Both sides check the URL: it must be at or under a listed URL (same scheme, host and port;
  path prefix on a segment boundary; no user info). The hub refuses before sending; the runner
  checks again and refuses with `not_listed` (audited `relay_refused`). An empty list is
  `relay_off`.
- Only a small set of headers passes each way (request: `accept`, `content-type`,
  `a2a-version`, `a2a-extensions`, `authorization` (the agent's own credential, when the hub
  holds one), `if-none-match`; answer: `content-type`, `content-length`, `cache-control`,
  `etag`, `location`, `a2a-version`, `a2a-extensions`). Cookies never cross.
- The runner never follows a redirect: a 3xx goes back as the answer, and the hub's own checks
  refuse it.
- `relay_error.code`: `not_listed`, `relay_off`, `too_many`, `unreachable`, `timeout`,
  `too_large`, `protocol`, and, from the hub only, `machine_offline` and `tunnel_lost`.
- `relay_request` and `relay_cancel` going up, or the answer frames going down, are
  `protocol_error`.

## 4. Exactly-once delivery

### 4.1 Streams

- **Up stream**: frames `event`, `thread_open`, `thread_close`, `command_result`, `interrupt_answer`, `prompt_submit`, numbered by the runner from
  1, gap-free.
- **Down stream**: `command` frames, numbered by the Machine DO from 1, gap-free.
- A stream lives as long as its **resume-token chain** (§4.3). A fresh stream (§4.4)
  restarts both numberings at 1.

### 4.2 Sender and receiver rules (both directions)

Sender:

1. Write the frame to the **durable outbox** (runner: SQLite; hub: Machine DO SQLite)
   with the next `seq` _before_ sending it.
2. Send frames in `seq` order; keep at most `max_inflight` (default 256) unacked frames on
   the wire.
3. On `ack{seq: n}` (or `nack{seq: n}`), delete outbox frames with `seq ≤ n`.
4. After a reconnect, resend every outbox frame with `seq >` the peer's cursor from
   `hello`/`welcome`, in order.

Receiver:

1. Keep `last` = the highest seq durably processed (persisted with the effect, in the same
   transaction where possible: the Machine DO appends to the Thread DO, then persists `last`).
2. Frame with `seq ≤ last`: duplicate; drop it and re-ack `last`.
3. Frame with `seq == last + 1`: process, persist, `last += 1`, ack (batched per §3.7).
4. Frame with `seq > last + 1`: gap; send `close{protocol_error}`.

Because the hub's Thread DO append and the Machine DO's `last` update are two objects, the
Machine DO also passes `event_id` to the Thread DO, which ignores an `event_id` it has already
appended (kept 24 h). That makes the cross-object step idempotent.

### 4.3 Resume-token lifecycle

1. The hub mints a resume token in every `welcome`: opaque, ≤ 128 chars, bound to
   `machine_id` and the stream, single-use, valid for **7 days**. Only its hash is stored.
2. The runner persists the latest token (local: its state dir, mode 0700; sandbox: its state
   dir, restored with the workspace backup) and presents it in the next `hello`.
3. Valid token → `resumed: true`; the old token is invalidated and the new one issued.
   Cursors from `hello`/`welcome` continue both streams.
4. Missing, unknown, expired or already-used token → `resumed: false` (§4.4). A sandbox
   restored from an old backup lands here, because its token was already used.
5. Revoking a machine invalidates all its tokens and closes the tunnel with `auth_revoked`.

### 4.4 Fresh stream

On `resumed: false` both sides restart numbering at 1:

- The runner renumbers its whole outbox from 1 (same order, same `event_id`s) and sends it.
  The hub dedupes by `event_id` (24 h window), so events delivered on the old stream are not
  appended twice.
- The hub renumbers its queued commands from 1 and sends them. The runner dedupes by
  `idempotency_key` (7-day store), so commands processed on the old stream are not applied twice.

## 5. Offline queue

- Commands for a machine that is not connected are written to the Machine DO's outbox
  (§4.2) and delivered **in order** when the runner reconnects, after `welcome`.
- The hub queues **prompt**, **approval**, **dispatch** and **cancel**. Clients see queued
  commands as "waiting for <machine>" (the thread's pending-task state and the machine's
  presence).
- A queued `prompt` (or `dispatch`) that the user removes before delivery is deleted from the
  outbox and the remaining frames are renumbered before the next send; once delivered it can
  only be cancelled (`cancel`).
- A queued `approval` whose interrupt expired before delivery is still delivered; the runner
  answers ACP `cancelled` for it and emits the expiry events (turn-event.md §5 rule 6).
- Queued commands expire after **7 days**: the hub drops them and emits
  `RunError{error, code: "expired"}` on the affected tasks.
- The runner's **outbox survives restarts** (SQLite). On start it reconnects and resends
  every un-acked frame in `seq` order; a crash between "write to outbox" and "send" loses
  nothing.

## 6. Validation by the hub

For every up frame, the Machine DO checks, in order:

1. The frame parses and matches this spec; else `close{protocol_error}`.
2. `event.envelope.thread_id` (or `thread_open.thread_id`, `thread_close.thread_id`, `interrupt_answer.thread_id`, `prompt_submit.thread_id`) is a thread hosted by this
   machine (registered by `thread_open` or created by a `dispatch` to it); else `nack{forbidden}`. `audit` is exempt (§3.6c).
3. The envelope validates against `crates/protocol/schemas/turn-event/envelope.schema.json`
   and its size ≤ 256 KiB; else `nack{invalid_envelope}` / `nack{too_large}`.
4. The Thread DO accepts it under turn-event.md §5; else `nack{invalid_sequence}`.

The machine identity comes **only** from the credential that authenticated the socket
(plan §4.8 item 4), never from `hello.machine_id`; a mismatch closes with `auth_invalid`.

## 7. Implementation notes for workers

- Types (M2B-001): one serde enum `Frame` tagged by `t`, plus `Command` tagged by `kind`;
  round-trip tests against every JSON example in this file.
- A pure `Sender` / `Receiver` state machine (no IO) implements §4.2–§4.4 and is tested with a
  simulated reconnect (resumed and fresh), duplicate frames, and a nack.
- MVP-000 needs only: `hello`, `welcome`, `event`, `ack`, `command{prompt, approval}`,
  `{"t":"ping"}`/`{"t":"pong"}`, with in-memory outboxes.
