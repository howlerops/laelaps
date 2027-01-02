# Spec: client ↔ hub HTTP API (v1)

> Status: **normative** · SPEC-003 · written by the ledger leader after the tracer bullet (MVP-000).
> Companions: `docs/specs/turn-event.md` (events and the subscription), `docs/specs/tunnel.md`
> (runner side). Implemented by M2-008 (threads), M2B-002 (machines), M2-003a (auth), M3-001 and
> the mobile web page (clients). Workers implement this spec; they never change it.

## 1. Principles

- Clients (desktop app, mobile web page, TUI, native mobile) **read** through the thread
  subscription WebSocket (turn-event.md §6) and **write** through the HTTP routes below. A client
  never re-POSTs to catch up and never sends commands over the subscription.
- Every write is **idempotent**: it carries an `Idempotency-Key` header (§3), so a client's
  outbound queue (plan §4.4) can retry blindly after a timeout, a reload or going offline.
- The hub turns writes into TurnEvents (appended to the Thread DO) and tunnel `command` frames
  (queued on the Machine DO, delivered when the runner is online). Effects are visible on the
  subscription; HTTP responses only acknowledge.
- JSON bodies, `snake_case` fields, ids per turn-event.md §2.

## 2. Auth

- Every route requires `Authorization: Bearer <access token>` (a session from the email sign-in,
  §5.7, the GitHub sign-in, §5.7a, or the one-time bootstrap; machines get their own credential by device-code pairing,
  M2-003a / M2B-005). The token identifies the **user and device**; the hub derives
  `author` / `resolved_by` (`Actor`) from it. Clients never send an `Actor`.
- Until M2-003a lands: the hub accepts only the literal token `dev` and only when the dev var
  `DEV_FIXTURES=1` is set; the actor is then `{kind:"user", id:"usr_dev", device_id:"dev_dev"}`.
  Any request without a valid token gets 401.
- A thread is visible to members of the org that owns its machine; roles (plan §4.2) gate writes
  (`viewer` gets 403 on every POST/DELETE).

## 3. Idempotency

- `Idempotency-Key: <1–128 chars, [A-Za-z0-9_:.-]>` is **required** on every POST and DELETE
  (missing → 400 `idempotency_key_required`).
- The hub stores `(key, user) → (request hash, status, response body)` for **24 hours**:
  - same key, same body → the stored response is replayed (same status), no new effect;
  - same key, different body → 422 `idempotency_mismatch`.
- The same key travels down the tunnel as the command's `idempotency_key` (tunnel.md §3.5).
- Clients generate the key once per user intent (ULID, prefix `idk_`) and persist it with the
  queued intent.

## 4. Errors

Every non-2xx response has this body:

```json
{
  "error": "already_resolved",
  "message": "this approval was already answered",
  "resolved_by": { "kind": "user", "id": "usr_2", "name": "Sam", "device_id": "dev_laptop" }
}
```

| Status | `error`                                                                       | When                                                   |
| ------ | ----------------------------------------------------------------------------- | ------------------------------------------------------ |
| 400    | `invalid_request`, `idempotency_key_required`                                 | malformed body / header                                |
| 401    | `unauthorized`                                                                | missing or invalid token                               |
| 403    | `forbidden`                                                                   | role or org does not allow it                          |
| 404    | `not_found`                                                                   | unknown thread, task, interrupt, machine               |
| 409    | `already_resolved` (+ `resolved_by`), `task_started`, `thread_busy_elsewhere` | first answer already won; pending task already started |
| 410    | `expired`                                                                     | the interrupt's `expires_at` passed                    |
| 422    | `idempotency_mismatch`, `invalid_sequence`                                    | key reused with another body                           |
| 429    | `rate_limited`                                                                | with `Retry-After`                                     |

Every `/v1/...` request counts against a per-caller limit (M2-013): 600 requests per 60 seconds,
30 subscribe attempts per 60 seconds, and 30 UI profile pushes and checks per 60 seconds (§5.17), keyed by the bearer token (or the client IP without
one). Past it the hub answers `429 rate_limited` with `Retry-After: 60`. The limit is per
Cloudflare location and approximate; clients back off and retry after the header's seconds.

## 5. Routes

All paths are under `https://<hub>/v1`.

### 5.1 Machines

**`GET /v1/machines`** → 200

```json
{
  "machines": [
    {
      "machine_id": "mch_laptop",
      "name": "my-laptop",
      "kind": "local",
      "presence": { "state": "online", "since": "2026-10-27T22:00:00.000Z" },
      "capabilities": {
        "harnesses": ["claude", "opencode"],
        "spawn": ["same_dir", "worktree"],
        "max_sessions": 32,
        "permission_mode": "default",
        "features": ["picks", "steers"]
      }
    }
  ]
}
```

A `local` machine also has `mine`, whether it is the caller's own (only then may they run and answer
tasks there, §5.9), and `person`, the name of whose it is, or `null`.

`features` names what a client may offer for a task on that machine, as its runner said hello
(tunnel.md): `picks`, a running session's mode, model and effort can be changed (§5.5a) and the
change holds; `steers`, a message can reach the agent while it works (§5.3 `now`). Left out until the
machine has said hello.

**`PATCH /v1/machines/{machine_id}`** `{ "name" }` → 200, the machine in the shape above (admin;
audited as `machine.rename`). The name is trimmed and 1 to 128 characters (`400 invalid_request`
otherwise). A revoked, unknown or other org's machine is `404 not_found`. No `Idempotency-Key` is
needed (setting a name twice is the same as once). The desktop's Machines screen uses it.

**`DELETE /v1/machines/{machine_id}`** → 200 `{ "id", "revoked_at" }` (admin, audited as
`machine.revoke`, idempotent): revokes the machine. It closes its live tunnel with `auth_revoked`,
and it is no longer listed. The desktop asks for a confirmation before it sends this.

### 5.2 Threads

**`POST /v1/threads`**: create a thread on a machine and (normally) start its first task. The
hub creates the Thread DO, records the machine as the thread's host, and queues a tunnel
`dispatch` command (tunnel.md §3.5).

```json
{
  "machine_id": "mch_laptop",
  "agent": "claude",
  "workspace": { "path": "/Users/me/src/app", "spawn": "worktree" },
  "permission_mode": "default",
  "title": "Upgrade axum",
  "prompt": {
    "task_id": "tk_01JBX0",
    "message_id": "msg_01JBX1",
    "parts": [{ "type": "text", "text": "Upgrade axum to 0.8" }]
  }
}
```

→ 201 `{ "thread_id": "th_01JBX2", "task_id": "tk_01JBX0", "status": "started" }`.
`permission_mode` is a request: the machine runs the thread in it only if it is the same or
stricter than the machine's own local mode (`plan` < `default` < `acceptEdits` <
`bypassPermissions`), otherwise in the local mode (tunnel.md §3.5, `dispatch`). The machine
advertises that local mode as `capabilities.permission_mode` in `GET /v1/machines` (omitted when
unknown), and clients offer only modes up to it and say when a choice was lowered. The thread's
`current_mode_id` state shows the effective mode.
`model` (optional, APP-007) is the value of the agent's `model` option to start with, as if somebody had
picked it right after the start (§5.5a): it is kept for every later session of the thread. An agent
without that option, or without that value, keeps its own model; the `session` state says which it is.
`workspace.spawn` is `same_dir` or `worktree` (plan §4.10); anything else is `400 invalid_request`,
and so is a mode the machine did not list in `capabilities.spawn` (once it has said hello). Nothing
is created or queued in either case.

**Capacity and offline machines.** The hub does not count a machine's sessions. The runner refuses
a `dispatch` beyond its `max_sessions` with `command_result{ok:false, code:"capacity"}` (tunnel.md
§3.6), and the hub then ends that task with `RunStarted` + `RunError{code:"capacity"}`: the thread
shows the task failed. If the machine is offline or asleep, the create is accepted as usual
(`201`, `status: "started"`) and the `dispatch` waits in the Machine DO's queue; it is delivered, in
order, after the runner's next `welcome` (tunnel.md §5). Clients show "waiting for <machine>" from
the machine's presence in `GET /v1/machines`.

`prompt` may be omitted (thread created idle). `task_id`/`message_id` are optional client-chosen
ids (so an offline client can render its own message before the hub answers); the hub generates
them when absent. Threads started on the runner itself (TUI, `/rc`) appear through tunnel
`thread_open` instead; clients learn about them from `GET /v1/threads`.

**`GET /v1/threads?machine_id=&status=&agent=&workspace=&q=&archived=&detached=&cursor=`** → 200 `{ "threads": [ { "thread_id", "title", "machine_id", "agent", "status": "idle|running|needs_you|done|failed|cancelled", "updated_at", "last_seq", "workspace", "archived", "detached", "pending_interrupts", "idea" } ], "next_cursor": null }`
(the D1 task index; `q` is FTS search, M2-\*).

- `workspace`: the thread's workspace path (the `workspace.path` it was created with), or `null`
  when it has none.
- `archived`: `true` for an archived thread. Archived threads are left out of the list unless
  the query has `archived=true`, which lists them **in addition to** the active ones (each row
  says which it is); deleted threads are never listed.
- `detached`: `true` for a thread whose local session on its machine stopped sharing or ended
  (`thread_close`, tunnel.md §3.4a). Detached threads are left out unless the query has
  `detached=true`, which lists them in addition to the others; the thread itself, its history
  and `GET /v1/threads/{thread_id}` are unchanged, and it is listed again once the session
  shares again.
- `pending_interrupts`: every open interrupt of the thread, oldest first, each
  `{ "interrupt_id", "title", "kind", "options": [ { "option_id", "name", "kind" } ] }`.
  `kind` is `approval|form|auth`. An `approval` lists its ACP options exactly as the agent sent
  them (option `kind` is `allow_once|allow_always|reject_once|reject_always`). A `form` or `auth`
  interrupt has `"options": []`: answer a form with `submitted` and an auth with `declined` or
  `cancelled`, as §5.4 says, and open its `url` (auth) or fields (form) from the thread
  (`GET /v1/threads/{thread_id}` and the subscription carry the `Interrupt` event). Only
  `needs_you` rows have entries (none when the agent stopped itself and waits for a message);
  every other row has `[]`. The array comes from the index row,
  written in the same upsert as `status`, so it is as fresh as `status` and costs no per-row
  lookup. Answer with `POST /v1/threads/{thread_id}/interrupts/{interrupt_id}` (§5.4).
- `idea`: only on a task that is the caller's own conversation about an idea (§5.21), `{ "id", "title",
  "now" }`: the idea's title as it reads now, and whether the idea's page shows this conversation
  (`true`) or a newer one took its place. A list names the task by the idea and opens the page.

- `status`: `idle` (no task started), `running`,
  `needs_you` (an approval is open, or the last task ended with `stop_reason: needs_person`:
  the agent waits for the person's next message), `done` (the last task ended in `RunFinished{success}` and
  no task is running or queued), `failed` (the last task ended in an error) and `cancelled`
  (the last task was cancelled). `done` lasts until the next prompt, which makes the thread
  `running` again. `failed` and `cancelled` are reported as themselves, never folded into
  `done`, and `status=done` does not include them. The `status=` filter accepts all six
  values; any other value is `400 invalid_request`. A client that does not know `failed` or
  `cancelled` should treat it like `done` (nothing is waiting on the user and nothing runs).
- `updated_at` and `last_seq` are the time and the event sequence of the **last index-changing
  event**, not of the last event: a new prompt, a run start or end, an approval opening or
  being answered, a title change, archive or delete. Streamed output and session-state changes
  (`StateDelta{session}`, usage) do not move them, so the list never costs a write per token.
  A client that needs the live head uses `head_seq` from `GET /v1/threads/{thread_id}` or the
  subscription's `hello`. The list is ordered by `updated_at`, newest first.
- A thread hosted before the index existed, or whose index write failed, appears after the
  hub's hourly reconcile (or at its next index-changing event).
- A deleted thread (`DELETE /v1/threads/{thread_id}`) is `404 not_found` on every
  `/v1/threads/{thread_id}/...` route, the same answer as an unknown thread, and is not listed.

**`GET /v1/threads/{thread_id}`** → 200 `{ "thread_id", "title", "machine_id", "agent", "workspace", "head_seq", "event_floor", "states": { "session": {…}, "usage": {…}, "thread": {…} } }`
(same `states` as the subscription `snapshot` message).

**`GET /v1/threads/{thread_id}/subscribe?after=<seq>`**: WebSocket, turn-event.md §6.
Native clients send `Authorization: Bearer`. Browsers cannot set headers on a WebSocket, so
(SPEC-006) they first call **`POST /v1/threads/{thread_id}/subscribe-ticket`** (Bearer, viewer
role, same thread/org check as subscribe) → 201 `{ "ticket", "expires_at" }`: 256 random bits,
only its SHA-256 stored, **single use, valid 60 seconds**, bound to the session, the user and
this thread. The page then opens `…/subscribe?after=<seq>&ticket=<ticket>`; the hub consumes
the ticket on the upgrade. A missing, reused, expired or other-thread ticket → 401 (same answer).
The session token never appears in a URL, and the ticket never appears in logs or audit
details. A ticket whose session was revoked before use is refused.

### 5.2b Delete a thread

**`DELETE /v1/threads/{thread_id}`** (admin, `Idempotency-Key`, audited as `thread.delete`) → 204.
The delete removes the thread's content (M2-012b):

- the Thread DO drops its event log, runs, states, tasks, interrupts, queued commands and
  idempotency records; it keeps only the `deleted` mark and the host info (machine, agent,
  workspace), so every `/v1/threads/{thread_id}/...` route answers 404, a repeat delete included;
- the task index keeps a tombstone row (`deleted_at` set, the title and open interrupts blank),
  so the list leaves the thread out and the Worker answers 404 before reaching the DO;
- every hub attachment a prompt named (`/v1/attachments/{org_id}/{attachment_id}` URLs of the
  thread's own org) loses its R2 object and its D1 row, so its signed URLs answer 404;
- open subscriptions are closed (1000 `thread deleted`);
- a task the runner is running gets a `cancel` command; its late output is accepted and dropped.

The audit log keeps the `thread.*` rows (they name ids, not content).

### 5.2c Export a thread

**`GET /v1/threads/{thread_id}/export`** (member, audited as `thread.export`) → 200
`Content-Type: application/x-ndjson`, `Cache-Control: no-store`: the stored event log as JSONL,
one turn-event envelope per line in `seq` order, each line ending in `\n`. Secrets are redacted
before events are stored (M2-012), so the export is redacted too. 404 for an unknown or deleted
thread. After retention has pruned the log (§5.13) the export starts at `event_floor + 1`.

### 5.2d Thread links (pull requests)

**`GET /v1/threads/{thread_id}/links`** (viewer) → 200 `{ "links": [ { "kind":
"pull_request", "url", "repo", "number", "task_id", "created_at" } ] }`, oldest first. M6-001;
served by the A2A Worker (the hub forwards the path). 404 for a thread of another org or none.

A link is recorded when the Thread DO appends a `Custom{name: "pr_opened"}` event
(turn-event.md §4.8) from the runner of a cloud workspace made from repos (§5.18): when a run
finishes successfully, that runner commits each repo whose tree changed as the agent
(`Laelaps agent <agent@laelaps.invalid>`), pushes its work branch (`git push -u origin
<work_branch>`, never forced; the outbound handler adds the GitHub token) and opens one **draft**
pull request per repo against the chosen branch, else the repo's default branch. A repo already
with an open pull request for its work branch is only pushed; a repo with nothing ahead of its
base gets none. When a run opens one and the task has more than one, every body names the task
and links the others. In a repo that GitHub doesn't call private, a build of an idea's brief gives
its number alone in the commit's and the pull request's title, and not the agent's answer. The runner's `repos/prs.json` records each repo's result. The hub stores a
link only when its repo is one of the workspace's repos (the workspace whose sandbox machine
hosts the thread) and its url is exactly `https://github.com/<repo>/pull/<number>`; anything else
is dropped. Each link is stored once (`task_links`, keyed by org, thread and url) and sends one
`pr_opened` push (§5.8); a repeated event sends nothing. The runner merges, approves and deletes nothing.

### 5.2e A task's pull requests, and merging one (APP-005)

Both ask GitHub with the **caller's own** connected accounts (§5.18), never with the app's access: what
GitHub would not let that person see or merge is not seen or merged here. Served by the A2A Worker.

- **`GET /v1/threads/{thread_id}/pulls`** (viewer) → `{pulls}`, one for each link of §5.2d (at most ten):
  `{repo, number, title, state, head, into, files, added, removed, checks, can_merge, stop}`. `state` is
  `open`, `merged`, `closed` or `unseen` (none of the caller's accounts reaches it, or GitHub did not answer).
  `checks`, of check runs and commit statuses together, is `none`, `running`, `passed`, `failed` or `hidden`
  (GitHub does not show them all to this account).
  `stop` is `null`, or why it can't be merged now: `{code, words}` with `no_access`, `conflicts`,
  `checks_failed`, `checks_running`, `blocked` (the repo's own rules), `closed` or `merged`.
- **`POST /v1/threads/{thread_id}/pulls/merge`** `{repo, number, head}` (member) → the same object, merged.
  `head` is the commit the person saw: `409 changed` when the task pushed since. A `stop` is `409` with its
  code. The draft mark is taken off first; the merge is a squash where the repo allows one, else a merge
  commit, else a rebase. The branch stays. Audited as `pull.merge`, also when GitHub refused.

### 5.3 Prompts and pending tasks

**`POST /v1/threads/{thread_id}/prompts`**

```json
{
  "task_id": "tk_01JBX5",
  "message_id": "msg_01JBX6",
  "parts": [{ "type": "text", "text": "Now add a test" }]
}
```

- Thread idle → 202 `{ "task_id": "tk_01JBX5", "status": "started" }`. The hub appends
  `UserMessage` (§6) and queues a tunnel `prompt` command.
- A task is running → 202 `{ "task_id": "tk_01JBX5", "status": "pending", "position": 1 }`. The
  hub appends `StateDelta{thread}` adding the task to `/pending_tasks`. When the running task
  ends, the hub starts the next pending task (UserMessage + `prompt` command) in order.
- `"now"`, `true` or `false`, says that the agent may read the message while it works on another
  task; its entry in `/pending_tasks` then has `"now": true` until it goes. With `true`, a message
  that has to wait is at once offered to the agent that works (tunnel.md
  §3.5 `steer`): 202 with `"sending": true`, and its entry in `/pending_tasks` has `"sending": true`.
  It stays pending until the agent has it: then the entry goes and `Custom{steer_delivered}` carries
  the message. When the agent does not take it, or its task ends first, `sending` goes and the
  message starts a turn of its own as usual, so it is read once. Not offered: a message with files or
  one that starts with `/`, one behind another that waits, and any more to an agent that takes none
  during this task. Without `now` a message always waits: a caller that follows its `task_id` needs
  that, because a message the agent takes has no run of its own.
- The machine is offline → same as above; commands wait in the Machine DO queue
  (tunnel.md §5) and the thread state shows the machine's presence.

**`GET /v1/threads/{thread_id}/pending`** → 200 `{ "pending": [ { "task_id", "preview", "author", "queued_at" } ] }`

**`DELETE /v1/threads/{thread_id}/pending/{task_id}`** → 204 (removed; `StateDelta{thread}`
emitted), or 409 `task_started` if it already started (then use cancel), or 409 `being_sent` while it is
`sending`.

**`POST /v1/threads/{thread_id}/pending/{task_id}/now`** → 202 `{ "task_id", "status": "sending" }`:
offers a waiting message to the agent now, whatever waits before it; again is the same answer. 400
for one sent without `now`, with files or as a `/command`, 409 `not_working` when no task can take it (none runs, or
it is being stopped), 409 `task_started` when it does not wait any more. Same role as a prompt.

### 5.4 Interrupts

**`POST /v1/threads/{thread_id}/interrupts/{interrupt_id}`**

```json
{ "outcome": { "type": "selected", "option_id": "allow" } }
```

`outcome` is one of `{type:"selected", option_id}` (approval), `{type:"submitted", data}` (form),
`{type:"declined"}` / `{type:"cancelled"}` (form/auth). The **first** accepted answer wins:

- 200 `{ "interrupt_id": "int_1", "resolved_by": {…} }`. The hub appends `InterruptResolved`
  (turn-event.md §4.5) and queues a tunnel `approval` command.
- Any later answer (different idempotency key) → 409 `already_resolved` with `resolved_by`.
- After `expires_at` → 410 `expired`.

### 5.5 Cancel

**`POST /v1/threads/{thread_id}/cancel`** `{ "task_id": "tk_01JBX5" }` → 202. The hub queues a
tunnel `cancel` command; the runner emits `InterruptResolved{cancelled}` for open interrupts and
`RunError{cancelled}` (turn-event.md §5 rule 6). Cancelling a task that already ended → 200 with
`{ "status": "already_finished" }` (no effect). To drop a pending task use §5.3 DELETE.

### 5.5a Session mode and config

**`POST /v1/threads/{thread_id}/session`** `{ "mode_id": "plan", "config": { "id": "model", "value": "opus" } }`
→ 202. Member role. The hub queues a tunnel `session_config` command (tunnel.md §3.5); the result
appears as `StateDelta{session}` on the subscription. Values must come from the thread's current
`session` state (`modes`, `config_options`), else 400 `invalid_request`.

What was picked holds for the thread: its runner keeps it, and so does the hub, which opens the
session in it again when the runner comes back without its disk (a cloud workspace whose container
was lost).

### 5.6 Attachments

**`POST /v1/attachments`** `{ "name", "mime_type", "size", "sha256"? }` → 201
`{ "upload_url", "url", "expires_at", "part" }`: the client PUTs the bytes to the signed R2
`upload_url` (≤ 20 MB) and puts `part` (a `{type:"file"}` part whose `url` is `url`) in a prompt.
(Implemented with WEB-003 / M1A-014.)

`sha256` (optional, 64 hex digits, any case; stored lowercase) is the SHA-256 of the bytes. When
given (M1A-014b):

- the `part` carries it, and the runner refuses the download if the bytes it gets differ
  (`RunError{code:"attachment"}`, the agent never sees the prompt);
- the `PUT` of a body whose SHA-256 differs answers **422** and stores nothing, so the
  attachment stays not uploaded and a later `PUT` of the right bytes is accepted.

Anything else as `sha256` is 400. `client_core::upload_attachment` always sends it.

### 5.7 Email sign-in (the app and the web page)

> One address may sign in by email: the hub's secret `SIGNIN_EMAIL`. It replaced the browser
> device code and the sign-in links `sm rc` printed (removed, with their routes). GitHub sign-in
> came back beside it (§5.7a, M2-003i). Machines still pair with device codes (`sm login`,
> M2B-005).

1. **`POST /v1/auth/email/start`** `{ "email" }` (no auth) → **202** `{ "status": "sent",
   "expires_in": 900 }` for **every** address, so the answer never says which one is allowed. Only
   for the allowed address (compared trimmed and case-insensitive) the hub makes a sign-in token
   (`sml_` + 256 random bits, single use, **15 minutes**; only its SHA-256 is stored) and mails
   `https://<hub>/signin#token=<token>` (the origin is `HUB_PUBLIC_URL`, else the request's). The
   token rides in the fragment, which a browser never sends to a server, so it reaches no access
   log or `Referer`. A body that is not an address → 400 `invalid_request`. More than 5 starts a
   minute or 20 an hour from one `CF-Connecting-IP` (an IPv6 address by its /64) → **429
   `rate_limited`** with `Retry-After`. At most one mail per 90 seconds and 40 an hour go to the
   allowed address; a start inside that answers 202 and sends nothing. A new token ends the earlier
   unused ones. The token is made and mailed after the answer (`waitUntil`), so every address gets
   the same work before it. Without `SIGNIN_EMAIL` → **503 `not_configured`**. With
   `DEV_FIXTURES=1` (a local hub only) the token is made before the answer, the 202 body also
   carries `"link"`, and the limits are off.
2. The app opens at `/signin#token=…` (or the person pastes the link), takes the token out of the
   address at once and calls **`POST /v1/auth/email/redeem`** `{ "token" }` (no auth) → **201**
   `{ "token", "expires_at", "user", "org", "role" }`: a session (device `web`, 7 days) for
   - the user whose `email` is that address (in the org where their role is highest); else
   - on a hub nobody has bootstrapped: a new org `Howlerops` and its owner with that address
     (the one-time bootstrap claim, so `POST /v1/auth/bootstrap` then answers 409); else
   - the sole owner, when that owner has no email yet (a bootstrap without `user_email`): the
     address becomes theirs.
   Anyone else → 403 `forbidden`. A used, expired or unknown token, or one for an address that is
   no longer `SIGNIN_EMAIL` → **410 `expired`** (one answer for all). The token is marked used
   before the session is made, so two redeems never both win. Audited (`auth.email.signin`, with
   `account`: `existing`, `linked` or `created`); the token and the address never reach an audit
   row, an error or a log.

Machines pair with device codes (M2B-005). Before a signed-in member approves one, the app shows
what the hub knows about it: **`POST /v1/devices/lookup`** `{ "user_code" }` (member) → 200
`{ "user_code", "requested_at", "expires_at", "ip", "country" }` (the requester's
`CF-Connecting-IP` and `CF-IPCountry`, null when absent) for a pending, unexpired code; anything
else → 404, counted as a failed attempt like a wrong code on approve (`429` past the limit).

The app stores the session at once: the link went to the person's own inbox, and only one address
can sign in, so there is no confirm step.

**`GET /v1/auth/options`** (no auth) → 200 `{ "email": bool, "github": bool }`: the sign-ins the
app offers on this page. `email` is whether the hub has `SIGNIN_EMAIL`; `github` is whether the
GitHub App's client id and secret are set **and** the request came to the hub's public origin
(`HUB_PUBLIC_URL`), the one page GitHub can return to. When `github` is false, `github_off` says
why: `not_configured` (no client id or secret on the A2A Worker), `secret_blank` (one is saved
but empty; the value is never shown) or `other_address` (another
page), with `github_url`, the public origin, for the second.

### 5.7a GitHub sign-in (M2-003i)

> Through the Laelaps GitHub App (the same app as §5.18's `github_app` tokens): GitHub's OAuth web
> flow with the app's Client ID and client secret, PKCE S256 on both legs. Served by the A2A
> Worker and forwarded by the hub path by path. Config on the A2A Worker: `GITHUB_APP_CLIENT_ID`,
> `GITHUB_APP_CLIENT_SECRET` (docs/ops/github-app.md); without them every route below answers
> **503 `not_configured`**. Only the hub's own web page can use it: the one allowed
> `redirect_uri` is `<HUB_PUBLIC_URL>/auth/github/callback`.

1. **`GET /v1/auth/github/authorize`** `?redirect_uri&code_challenge&code_challenge_method=S256&state`
   (no auth; the browser navigates here) → **302** to `https://github.com/login/oauth/authorize`
   with the app's client id, the callback, the hub's own `state` (`ost_` + 256 random bits, single
   use, **10 minutes**, stored as SHA-256) and the hub's own S256 challenge. A `redirect_uri` that
   is not exactly the callback, a method other than `S256`, a challenge that is not 43 base64url
   characters or a `state` that is not 8-128 of `[A-Za-z0-9-._~]` → 400 `invalid_request`, nothing
   stored. More than 10 starts a minute or 60 an hour from one `CF-Connecting-IP` (IPv6 by its
   /64) → **429 `rate_limited`** with `Retry-After`. Each start purges expired requests and codes.
2. **`GET /auth/github/callback`** `?code&state` (GitHub's redirect) consumes the state, trades the
   code at GitHub (client id, client secret, the hub's verifier), reads `GET /user` and decides who
   that is:
   - an open invite for that account (§5.9): they join its org with its role, or keep the role
     they have there; else
   - the user whose `github_id` is the account's numeric id (their `github_login` is refreshed;
     another user holding that login loses it); else
   - a user with that login and no `github_id`, made less than 7 days ago (linked by id now); else
   - when GitHub's **verified primary** email (`GET /user/emails`) is `SIGNIN_EMAIL`: whoever
     §5.7's redeem would sign in for that address (the user with it, a new org and owner on an
     empty hub, or the sole email-less owner), linked to this account unless they already have
     another one.

   → **302** to `<hub>/#/auth/github?code=<oac_…>&state=<the app's state>` (the hub's code: single
   use, **2 minutes**, stored as SHA-256). Anyone else, a decline at GitHub, or GitHub failing →
   **302** to `<hub>/#/auth/github?error=access_denied|server_error&state=…`, nothing created or
   changed. An unknown, used or expired `state` → 400 `invalid_request` (no redirect: nothing says
   where to). Redirects carry `Cache-Control: no-store` and `Referrer-Policy: no-referrer`.
3. **`POST /v1/auth/github/token`** `{ "code", "code_verifier", "redirect_uri" }` (no auth) →
   **201** `{ "token", "expires_at", "user", "org", "role" }` (device `web`, 7 days, as §5.7). A
   wrong verifier or `redirect_uri`, or a used, expired or unknown code → **400 `invalid_grant`**,
   and the code is spent. Audited: `auth.github.signin` (`github_login`, `by`), and
   `auth.github.link` when this sign-in linked the account (`by`: `login`, `email` or
   `email_created`). Joining by an invite is `member.join` (`github_login`, `role`, `invited_by`).

**Link from Settings.** **`POST /v1/auth/github/link`** `{ "redirect_uri", "code_challenge",
"code_challenge_method", "state" }` (any member's session; same checks and limit as step 1) → 200
`{ "url" }`, the GitHub address to open. The callback then links nothing: it returns
`?code&state&intent=link` (or `?error=already_linked` when the account belongs to another
member), and the app trades the code at **`POST /v1/auth/github/token`** with the **same
session** → 200 `{ "linked": true, "github_login" }` (audited `auth.github.link`, `by`:
`settings`). Without that member's session → 400 `invalid_grant` (code spent); the account taken
meanwhile → 409 `conflict`. With `"select_account": true` in the body (M6-001c) the GitHub
address carries `prompt=select_account`, GitHub's account picker, so another of the person's
GitHub accounts can be connected. A person may link several accounts (§5.19); the first one is
also the one they sign in with, and GitHub sign-in finds a member by any account they connected.
Each link, and each GitHub sign-in, keeps the GitHub App's user access and refresh tokens from
the trade, sealed with the master key, for the repo list (§5.19); they are never in an answer.

Codes, tokens, verifiers and the client secret never reach an audit row, a log or an error.

### 5.8 Push notifications

> M2-011. Web Push (RFC 8291 aes128gcm, RFC 8292 VAPID), and Apple's push service for the iPhone
> app (APPS-006); FCM later behind the same hub provider trait.

- **`GET /v1/push/vapid-public-key`** → 200 `{ "public_key" }` (base64url, uncompressed P-256 point) (the page passes it to `pushManager.subscribe`).
- **`POST /v1/push/subscriptions`** `{ "endpoint", "keys": { "p256dh", "auth" } }` (member) → 201,
  or 200 with the same id when this user and device already registered the endpoint. The iPhone app
  sends `{ "endpoint": "apns://production/<token>" }` and no keys.
  **`DELETE /v1/push/subscriptions`** `{ "endpoint" }` → 204. Both are idempotent by the endpoint
  itself, so they are the one exception to §3: `Idempotency-Key` is accepted but not required.
- **`GET` / `PUT /v1/push/prefs`** `{ "classes": { "approval_needed", "task_done", "task_failed", "machine_back", "pr_opened" },
  "muted_threads": [..], "quiet_hours": { "start": "22:00", "end": "07:00", "tz": "Europe/Berlin" } }`.
- **Payload** (encrypted to the subscription): `{ "kind", "thread_id", "task_id", "interrupt_id"?,
  "title", "actions"? }`. `title` is generic ("Approval needed", "Task finished", "Task failed", or
  "Waiting for you": an `approval_needed` without an `interrupt_id`, when the agent waits for a message);
  no prompt text, tool input, file names or agent output ever appears in a push. A `machine_back`
  also carries `"machine_id"` (its title stays generic: "Machine back online"). A `pr_opened`
  (M6-001, one per pull request a cloud workspace's runner opened, §5.2d) has the title "Pull
  request opened" and no link: the app reads `GET /v1/threads/{id}/links`. `actions` (for an
  approval) carries `{ "action", "option_id" }` pairs; the service worker answers through
  §5.4 with the page's session — there is no unauthenticated action route.
- One pending notification per task (`Topic` = task id), and one per pull request link for
  `pr_opened`. A user cancel (`RunError{cancelled}`) sends nothing.

### 5.9 Members and invites

> M2-003b, AUTH-010. An invite is for one GitHub account, and that account accepts it by signing in
> with GitHub (§5.7a). The hub sends nothing: whoever invites them passes the word on.

**Members and invites** (all scoped to the org of the session; no session is 401):

| Route | Role | Notes |
| ----- | ---- | ----- |
| `GET /v1/members` | viewer | `{ members: [{ user_id, display_name, github_login, role, joined_at, apps_email }] }`; `apps_email`, the address they open live apps with (§5.22), is there for an admin, and for everybody on their own row |
| `POST /v1/invites` `{ github_login, github_id?, role?, apps_email? }` | admin | 201 `{ invite: { id, github_login, github_id, role, expires_at_ms } }`; `github_id` is the account's numeric id (`GET /v1/github/users/{login}`, §5.19), a whole number above 0; `role` (default `member`) may not exceed the inviter's own (403); 409 if the account is already a member or has an open invite; the login is stored lowercase; valid 14 days |
| `GET /v1/invites` | admin | open invites |
| `DELETE /v1/invites/{id}` | admin | 404 if not an open invite of this org |
| `PATCH /v1/members/me` `{ display_name }` | viewer | what the others see you as, 1 to 80 characters |
| `PATCH /v1/members/{user_id}` `{ role }` | admin | never above your own role, never yourself, 404 for another org's user |
| `PUT /v1/members/{user_id}/email` `{ email }` | admin, their own too | the address somebody opens live apps with; `null` for the one they sign in here with. Never of somebody above your own role |
| `DELETE /v1/members/{user_id}` | admin | same limits; the member's sessions in the org end at once |

Every mutation is audited (`member.invite`, `member.invite.revoke`, `member.join`, `member.name`,
`member.role`, `member.email`, `member.remove`). The hourly cron deletes expired invites.

**Who an invite lets in.** With a `github_id`, the account with that id, whatever it is called now.
Without one, the account that holds the login, for 7 days (a login can change hands). It works once,
and only while whoever made it is still an admin or the owner there. Somebody who was removed comes
back as the same person; a member keeps the role they have. A new person's name is their GitHub
profile's, else the login, and theirs to change.

**What stays a person's own**, whatever anybody's role (`403` for the others):

- *A computer* (`kind: "local"`): only who paired it starts tasks there, writes to them, answers
  their questions, stops them, or publishes an agent on it. A computer nobody is recorded for is the
  org owner's. Publishing one (§5.13) lets the agents its rules name send it work: that is its
  person's own choice.
- *A cloud workspace*: as before, only its owner opens, starts and steers it (§5.18).
- *An org credential* (§5.12): only who added it uses it in a workspace, replaces it or tests it.
- *Push notifications* (§5.8) about a task go to the person whose computer or workspace it runs on.

Everybody in the org can read every task, whosever it is.

### 5.10 Approval presets

A preset lets the approvals in one workspace be allowed without asking: those of one ACP tool
kind (`read`, `edit`, `delete`, `move`, `search`, `execute`, `think`, `fetch`, `switch_mode`,
`other`), those of one tool call title, or those matching both. `workspace` is the thread's
`workspace.path`; `machine_id` narrows it to one machine (absent: any machine). A client adds one
when someone answers an approval with an `allow_always` option (client-core
`preset_for_answer`); the runner's auto-allow (M4-008) reads them and resolves a matching
interrupt with `resolved_by {kind:"policy"}`. Presets only allow; a refusal is never remembered.

**`GET /v1/presets?workspace=&machine_id=`** (viewer) → 200 `{ "presets": [ { "id", "workspace",
"machine_id", "tool_kind", "title", "decision": "allow", "created_by", "created_at_ms" } ] }`,
oldest first. Absent fields are `null`. With `machine_id`, that machine's presets and those for
any machine. An unknown query parameter is **400 `invalid_request`**.

**`POST /v1/presets`** (member) `{ "workspace", "machine_id"?, "tool_kind"?, "title"? }` → **201**
`{ "preset": {...} }`, or **200** with the existing preset when one says the same. `workspace`
(at most 1024 characters) and one of `tool_kind` or `title` (at most 512) are required; another
field, an unknown kind or a wrong type is **400 `invalid_request`**. An org keeps at most 1000
presets (**409 `conflict`** past that). Audited as `preset.create`.

**`DELETE /v1/presets/{id}`** (member) → 200 `{ "deleted": id }`; an id of another org, or one
already deleted, is **404**. Audited as `preset.delete`.

### 5.11 Backups

An org's thread logs, copied to R2 for disaster recovery (docs/ops/dr.md). Owner only on every
route. A backup covers the org's threads in `thread_id` order, 25 a call: the first page is
written by the create, the rest by `continue`. Each thread is its export (§5.2c) at
`dr/{org}/{backup}/threads/{thread}.jsonl` in the `BACKUPS` bucket; `manifest.json` beside them
lists each thread's host machine, info and, for a pruned thread, its event floor (§5.13). A deleted or never-created thread is counted in
`skipped_count` and not written. A backup is `{ "id", "status": "running" | "complete",
"created_at_ms", "updated_at_ms", "thread_count", "skipped_count", "bytes" }`.

**`POST /v1/backups`** → **201** `{ "backup": {...}, "page": { "exported", "skipped", "bytes" } }`.
Audited as `backup.create`.

**`POST /v1/backups/{id}/continue`** → 200, the same shape, for the next page; on a complete
backup an empty page. Audited as `backup.continue`.

**`GET /v1/backups`** → 200 `{ "backups": [...] }`, newest first, at most 100.
**`GET /v1/backups/{id}`** → 200 `{ "backup": {...} }`; another org's id is **404**.

**`POST /v1/backups/{id}/restore`** `{ "thread_id"? , "after"? }` → 200 `{ "restored": [ids],
"skipped": [ { "thread_id", "reason" } ], "next_after": id | null }`. With `thread_id`, that
thread (**404** when the backup does not hold it); otherwise the next 25 after `after`. A thread
is rebuilt only when it is empty now: one that was deleted, or that the hub lost. The rebuilt log
has the same `seq` numbers and states; its task row comes back. Reasons: `exists` (it has events;
nothing is overwritten), `other_org` (another org hosts that id), `missing_object` (the R2 object
is gone). Replayed events send no notifications. Attachments the thread named are not in the
backup; a deleted thread's attachments stay deleted. Audited as `backup.restore`.

### 5.12 Org credentials

The org's service credentials: GitHub tokens, bring-your-own agent API keys, Cloudflare Access
service tokens and Cloudflare deploy tokens (docs/ops/secrets.md). Admin and owner only on every
route. The hub stores a value envelope-encrypted in D1 (AES-256-GCM with a fresh data key per
row, the data key wrapped by the master key) and never returns it. A model key is not stored at
all: the row names a Cloudflare Secrets Store secret, and the key stays there. Without a master
key configured, every route that seals or opens a value is **503** `not_configured`.

A credential is `{ "name", "kind", "version", "hint", "secret_name", "created_at_ms",
"updated_at_ms", "last_tested_at_ms", "last_test_ok" }`. `name` is 1 to 64 of `[a-z0-9_.-]`,
starting with a letter or digit. `kind` is `github_token`, `agent_api_key`,
`access_service_token`, `cloudflare_deploy_token` or `model_key`. `hint` is the last four
characters of a value of 12 or more, else empty. `secret_name` is set only on a `model_key`. An
`agent_api_key` whose value is a Claude plan OAuth token (`sk-ant-oat…`, from `claude
setup-token`) is `400` (M4-009d): agents other than Claude Code never run on the Claude plan.

A credential is its person's: only who added it may replace or test it, or name it in a workspace's
bindings (**403** `forbidden`); the org's owner may delete one that isn't theirs. In a listing it has
`mine`. A `secrets_store:<NAME>` source, a secret of whoever runs the hub, is the org owner's alone.

**`GET /v1/secrets`** → 200 `{ "secrets": [...] }`, by name.

**`PUT /v1/secrets/{name}`** `{ "kind", "value" }`, or `{ "kind": "model_key", "secret_name" }` →
**201** on create, 200 on a rotation, `{ "secret": {...} }`. A rotation bumps `version` and clears
the last test. A value is at most 8 KiB; an org holds at most 200 credentials (**409**
`conflict`). Any other field is **400**. Audited as `org_secret.set` with the kind and version,
never the value.

**`POST /v1/secrets/{name}/test`** → 200 `{ "name", "kind", "ok", "problem" }`: the value
decrypts with the current or previous master key and has the shape of its kind (`ghp_` and the
other GitHub prefixes, `ID.access:SECRET` for an Access token). It does not call the provider.
Audited as `org_secret.test`.

**`DELETE /v1/secrets/{name}`** → 200 `{ "deleted": name }`; **404** when there is none. Audited
as `org_secret.delete`.

### 5.13 Retention

How long the hub keeps an org's thread events (plan §4.2). The hourly job prunes each thread:
events older than `event_retention_days` go, cut at a task boundary, and terminal output older
than `terminal_retention_days` is cleared in place (turn-event.md §6 step 6). A thread's info
(`GET /v1/threads/{id}`) reports `event_floor`, the last pruned seq (0 when none).

**`GET /v1/retention`** (viewer) → 200 `{ "event_retention_days", "terminal_retention_days" }`;
the defaults are 90 and 30.

**`PUT /v1/retention`** (admin) `{ "event_retention_days"?, "terminal_retention_days"? }` → 200,
the same shape. Each is a whole number of days from 1 to 3650, and at least one is set; any
other field is **400**. A shorter period applies on the next sweep, which reaches every thread
within a few runs (50 threads a run). Audited as `org.retention.set` with the old and new
values.

### 5.14 Flow triggers

What starts a flow run besides a person (plan §4.9). A trigger has a unique `name` in the org,
a `flow` (the flow file, YAML, at most 64 KiB), `inputs` (input templates) and a `kind`:
`manual`, `github` or `schedule`. In `inputs`, a string that is exactly `{{path}}` takes the
value at that path with its JSON type (`null` when missing); text around a template makes it
text (`""` when missing). Paths read `{event, trigger: {id, name, kind}, fired_at_ms}`.

**`GET /v1/triggers`** (member) → 200 `{ "triggers": [...] }`, by name. Never the webhook secret.

**`PUT /v1/triggers/{name}`** (admin) `{ "kind", "flow", "inputs"?, "enabled"?, "github"?,
"schedule"?, "rotate_secret"? }` → **201** new or 200 replaced, `{ "trigger" }`.
- `github: { "repo": "owner/name", "on": [...], "label"? }`, `on` from `issue_labelled`,
  `pr_comment` (a person's comment on a pull request that starts with `/agent`; `event.command`
  is the rest) and `ci_failed` (`workflow_run` completed with conclusion `failure`). `label`
  goes only with `issue_labelled`. The answer has `trigger.webhook_path`, and `webhook_secret`
  (`whsec_...`) when the trigger is new or `rotate_secret` is true: the only time the hub
  shows it. Point a repository webhook (content type JSON, those events) at the path with that
  secret. Needs the master key (**503** `not_configured` without it).
- `schedule: { "cron", "jitter"?, "overlap"? }`: five fields, UTC (minute hour day month
  weekday; `*`, lists, ranges, steps); `jitter` 0 to 3600 seconds, the same delay every time
  for a given trigger and time; `overlap` `skip` (default: a time is skipped while the last run
  still goes) or `allow`. The Cron Trigger sweeps due schedules every five minutes; a missed
  time is not caught up. The trigger shows `next_at_ms` and `next_due_ms` (with the jitter).
- A trigger's kind does not change (**409**); an org keeps at most 100 (**409**
  `limit_reached`). Audited as `flow_trigger.set`.

**`DELETE /v1/triggers/{name}`** (admin) → 200 `{ "deleted": name }`. Audited
`flow_trigger.delete`.

**`POST /v1/triggers/{name}/run`** (member) `{ "inputs"? }` → **201** `{ "run_id", "trigger" }`.
Any kind, on or off; `inputs` replace the rendered ones key by key. A flow the engine refuses
is **400**. Audited `flow_trigger.run`.

**`POST /v1/hooks/github/{trigger_id}`** (no session; GitHub's `X-Hub-Signature-256` is the
check, **401** when it does not match) → 202 `{ "run_id" }` started, 202 `{ "ignored" }` for
an event the trigger does not start on (or when it is off), 200 for `ping`, and 200
`{ "run_id", "duplicate": true }` for a delivery id (`X-GitHub-Delivery`) seen before. A start
that fails lets go of the delivery id, so GitHub's redelivery tries again.

### 5.15 A2A agents (edge out)

An org can publish fleet agents to any A2A 1.0 client (plan §1 "Our agents & flows → the world";
`crates/hub/src/a2a`). An agent is one harness on one machine, in one workspace. Clients use an
org A2A key, never a session.

Since M2-004a these routes are served by the A2A Worker (`sm-hub-a2a`, `crates/a2a-worker`), which
the hub forwards every `/v1/a2a/...` and `/a2a/...` request to; clients still call the hub, and
the paths, answers and errors below are the same. If the hub cannot reach that Worker it answers
**502** `a2a_unavailable`.

**`GET /v1/a2a/keys`** (admin) → 200 `{ "keys": [...] }`: `id`, `name`, `prefix`, `created_by`,
`created_at_ms`, `last_used_at_ms` (written at most once a minute), `revoked_at_ms`. Never the key.

**`POST /v1/a2a/keys`** (admin) `{ "name" }` → **201** `{ "key", "secret" }`. `secret` (`sma_...`)
is shown only here; the hub keeps its hash. A name is unique in the org (**409** `conflict`); an
org keeps at most 50 keys, revoked ones too (**409** `limit_reached`). Audited `a2a_key.create`.

**`DELETE /v1/a2a/keys/{id}`** (admin) → 200; the key stops working at once. Audited
`a2a_key.revoke`.

**`GET /v1/a2a/agents`** (member) → 200 `{ "agents": [...] }`, each with its `card_url`.

**`PUT /v1/a2a/agents/{name}`** (admin) `{ "machine_id", "harness", "workspace": { "path",
"branch"?, "spawn"? }, "description"?, "permission_mode"?, "skills"? }` → **201** new or 200
replaced, `{ "agent" }`. The machine must be the org's and not revoked, and must offer the
harness when it lists any; the workspace must pass the machine's spawn check. At most 16 skills
(`{ "id", "name", "description"?, "tags"?, "examples"? }`) and 50 agents per org. Audited `a2a_agent.set`.

**`DELETE /v1/a2a/agents/{name}`** (admin) → 200. Audited `a2a_agent.delete`.

A client sends `Authorization: Bearer sma_...` (**401** without a live key; another org's agent
is **404**) to:

- **`GET /a2a/agents/{id}/.well-known/agent-card.json`**: the agent's card, with one JSON-RPC
  interface at `/a2a/agents/{id}`, bearer auth, the skills, `capabilities.streaming: true`
  (M1A-005b) and `capabilities.pushNotifications: true` (M1A-008).
- **`POST /a2a/agents/{id}`**: one JSON-RPC 2.0 request with header `A2A-Version: 1.0` (a missing
  or other version is `VersionNotSupportedError`). Errors are JSON-RPC errors in a 200 answer.
  - `SendMessage` with a user message of text parts (another part kind is
    `ContentTypeNotSupportedError`). Without `contextId` it makes a thread on the agent's machine
    with the message as its first prompt; the task is that prompt's task and `contextId` is the
    thread. With only `contextId`, the message is that thread's next prompt and a new task whose
    `referenceTaskIds` names the one before; a context of another agent or org is `-32602`. A
    `taskId` (answering a task that waits for input) is `UnsupportedOperationError` for now. Ids come from the key and `messageId`, so a retried message makes nothing new. The
    answer is the task as it stands.
  - `GetTask` `{ "id", "historyLength"? }` projects the thread's TurnEvents for that task to an A2A
    task (`TaskNotFoundError` for a task the key's org did not make).
  - `SendStreamingMessage` (params as `SendMessage`) and `SubscribeToTask` `{ "id" }` (M1A-005b)
    answer `text/event-stream`, one `data: <JSON-RPC response>` frame per item: the task as it
    stands first, then a `statusUpdate` or `artifactUpdate` for each TurnEvent of the task after
    it, in log order. The stream ends when the task reaches a final state (a task already final
    answers itself alone); a client that loses it subscribes again. Every update carries
    `metadata["ext/seq"]`, the event's `seq`, so a reader can drop repeats. How each TurnEvent
    maps (text, tools, diffs in 2000-line chunks, interrupts, usage, subagents, checkpoints) is
    in [a2a-ext.md](a2a-ext.md). Errors before the stream opens (bad version, bad params, an
    unknown task) are a plain JSON-RPC error answer.
  - `ListTasks` `{ "contextId"?, "status"?, "pageSize"?, "pageToken"?, "historyLength"?,
    "statusTimestampAfter"?, "includeArtifacts"? }` (M1A-005c) answers `{ "tasks",
    "nextPageToken", "pageSize", "totalSize"? }`: the agent's tasks the key's org made, newest
    first. `pageSize` is 1 to 50 (default 20); `nextPageToken` is `""` on the last page and is
    passed back as `pageToken` unchanged. `contextId` keeps one thread's tasks, `status` one
    state, `statusTimestampAfter` (RFC 3339) tasks whose status changed later. `totalSize` is
    there only without a `status` or timestamp filter. Artifacts are left out unless
    `includeArtifacts` is true; `historyLength` keeps the last N history messages. A bad token or
    value is `-32602`.
  - `CancelTask` `{ "id" }` (M1A-005c) asks the thread to cancel the task, as
    `POST /v1/threads/{id}/cancel` does, and answers the task as it then stands. A task the
    runner has not started is dropped and reads `CANCELED` at once; a running one stays
    `WORKING` until the runner's `RunError{cancelled}` makes it `CANCELED`. Asking again is
    safe: a cancelled task answers itself, and a repeat while it runs asks nothing new. A task
    that is `COMPLETED`, `FAILED` or `REJECTED` is `TaskNotCancelableError` (`-32002`); another
    org's or an unknown task is `TaskNotFoundError` (`-32001`).
  - **Extensions** (M1A-005c). Our TurnEvent extension is optional. Only a request whose
    `A2A-Extensions` header lists its URI gets its `ext/kind` parts, `ext/usage` metadata and
    artifact `ext/kind` metadata, in stream frames and in plain answers alike, and its stream
    answer carries `A2A-Extensions` naming it. Any other client gets plain A2A: text messages,
    text and diff artifacts, states. `ext/seq` is on every update either way.
  - **Push notifications** (M1A-008; `crates/hub/src/a2a/push_out.rs`). A client names a
    webhook for one of its tasks with `CreateTaskPushNotificationConfig` `{ "taskId", "id"?,
    "url", "token"? }`, or with `configuration.taskPushNotificationConfig` on `SendMessage` (a
    bad config there makes no task; without an `id` it gets one from the message, so a retry
    replaces it). The `url` must be `https` to a public address (the registry's URL guard;
    `-32602` otherwise), `id` is 1 to 100 of `[A-Za-z0-9_.:-]` (default `ppc_` and 32 hex),
    `token` is at most 512 bytes, `authentication` is refused (`-32602`), and a task has at most
    10 configs. Creating an `id` again replaces that config and enables it again.
    `GetTaskPushNotificationConfig` and `DeleteTaskPushNotificationConfig` `{ "taskId", "id" }`
    (an unknown `id` is `-32602`; delete answers `null`) and
    `ListTaskPushNotificationConfigs` `{ "taskId" }` (one page) read and remove them. Another
    org's or an unknown task is `TaskNotFoundError`.
    Each time the task's status changes (a run starts, finishes, fails, asks or is answered), the
    webhook gets one `POST` with `Content-Type: application/a2a+json`, the token in
    `X-A2A-Notification-Token`, and one stream item: a `statusUpdate` while the task works or
    waits, the whole `task` (artifacts, no history) once it is final. Each status is sent once
    per config; statuses that change faster than the Queue `sm-hub-a2a-push-out` delivers are
    sent as the newest. The webhook has 15 s to answer 2xx; redirects are not followed, and the
    name is resolved and checked again before every delivery. A failed delivery is retried after
    10 s, doubling to at most 5 minutes; after 5 failures in a row the config is disabled.
    `GetTask` and `SendMessage` answers show each config in
    `metadata.pushNotificationConfigs`: `[{ "id", "state": "active" | "disabled", "failures",
    "lastError"? }]`.
  - The extended card answers `ExtendedAgentCardNotConfiguredError` for now.

**Flows as agents** (M5C-012; `crates/hub/src/a2a/flows.rs`). An org can also publish a flow
file as an A2A agent; each message starts one run of the flow.

**`GET /v1/a2a/flows`** (member) → 200 `{ "flows": [...] }`, each with its `card_url`.

**`PUT /v1/a2a/flows/{name}`** (admin) `{ "flow", "description"?, "input"?, "inputs"?,
"skills"? }` → **201** new or 200 replaced, `{ "flow" }`. `flow` is the flow file (at most 48 KiB),
checked by the Flow DO as a run would be; a file it refuses is **400** `invalid_request` naming
the problems. `input` names a declared string input that a message's text fills; `inputs` (at most
16 KiB) sets declared inputs to fixed defaults and must not name `input`. The description falls
back to the flow's own. Skills as for agents (with none, the card has one skill
`flow.{flow name}`); at most 50 flows per org. Audited `a2a_flow.set`.

**`DELETE /v1/a2a/flows/{name}`** (admin) → 200 `{ "deleted" }`. Audited `a2a_flow.delete`.

With a key, as for agents:

- **`GET /a2a/flows/{id}/.well-known/agent-card.json`**: the card, at `/a2a/flows/{id}`, with
  `capabilities.streaming: true` and `capabilities.pushNotifications: false`.
- **`POST /a2a/flows/{id}`**, JSON-RPC as above:
  - `SendMessage`: a user message of text and data parts. Data objects set inputs over the
    published defaults; text parts, joined with a blank line, fill the `input` input (text with no
    `input` set is `-32602`, and so is a message with neither). Each message starts a new run; its
    id is the task's `contextId`, and a retried `messageId` starts nothing new. A `contextId` or
    `taskId` is `UnsupportedOperationError`, a push config `PushNotificationNotSupportedError`.
  - `GetTask`, `ListTasks`, `SendStreamingMessage`, `SubscribeToTask` and `CancelTask` work as for
    agents. The task is the run: it works while steps run and ends `COMPLETED`, `FAILED` or
    `CANCELED` with the run. Each succeeded step with an output is one artifact, `step:{path}`
    (`:{iteration}` added in a loop), holding that output as one data part; a stream sends the
    task first, then an `artifactUpdate` as each step finishes and a `statusUpdate` as the run's
    state changes, and ends when the run does. `CancelTask` cancels the run.

**Agent steps of a flow** (M5C-003b; `crates/hub/src/a2a/flow_steps.rs`). An `agent:` step of a
run in the Flow DO picks an agent of the run's org with the step's selector (`id:`, `label:` or
`skill:`; a published local agent, or an outside agent of §5.16) and asks it in a thread of its own,
under the run's actor. A local agent gets a new thread on its machine; an outside agent is asked as
in §5.16. The child's thread and task ids are derived from the step's idempotency key, so a
restarted Flow DO starts nothing twice. A reply that misses the step's `output.schema` is sent
back once with what was wrong; the step then ends with the reply's JSON at
`steps.<id>.output.output` and the child task at `steps.<id>.output.task`, and the run's
`SubagentStarted` carries the child's thread and task. The Flow DO reaches these through its `A2A`
service binding (`/internal/flow-agents/{candidates|schema|start|run|status|cancel}`), never from
outside.

An `output.schema` that is not inline JSON names one of the org's saved schemas:

**`GET /v1/a2a/schemas`** (member) → 200 `{ "schemas": [{ "name", "schema", "updated_at_ms" }] }`.

**`PUT /v1/a2a/schemas/{name}`** (admin) `{ "schema" }` → 200 `{ "schema": { "name", "schema" } }`.
`name` is 1-64 of `[a-z0-9_.-]`; `schema` is a JSON Schema object of at most 16 KiB; at most 100
per org (**409** `too_many`). Audited `flow_schema.set`.

**`DELETE /v1/a2a/schemas/{name}`** (admin) → 200 `{ "deleted" }`; **404** if there is none. Audited
`flow_schema.delete`.

A2A calls have no person to audit; the `a2a_tasks` table is their record.

### 5.16 Agent registry (edge in)

The org's registry of agents (plan §1.2, §4.2; `crates/hub/src/a2a/registry.rs`, M2-004). An
agent is `local` (a harness on one of the org's devices), `managed` (a runner the hub launches,
M4-007) or `byo` (an outside A2A agent, by URL). Only `byo` agents have a URL: `local` and
`managed` agents reach the hub through their tunnel and skip every URL check. Served by the A2A
Worker, like §5.15.

**`GET /v1/agents`** (member) → 200 `{ "agents": [...] }`, each `{ "id", "kind", "name", "url",
"device_id", "card", "card_url", "card_fetched_at_ms", "card_expires_at_ms", "signed_by",
"relay_machine_id", "created_at", "updated_at" }`. `signed_by` is `{ "kid", "alg" }` once a signed
card was seen. `relay_machine_id` is set for an agent reached through a runner (below).

**`POST /v1/agents`** (admin) `{ "kind", "name", "url"?, "device_id"?, "via_machine_id"? }` → **201** `{ "agent" }`.
`byo` needs `url` and the others must not have one; only `local` takes `device_id` (one of the
org's devices, else **404**). A name is unique in the org (**409** `conflict`); an org keeps at
most 50 agents (**409** `limit_reached`). For `byo`, before anything is kept:

- The URL must be `https` with no user info, and its host a public name or address: never
  loopback, private, link-local (169.254.0.0/16, so no metadata service), shared, documentation,
  multicast or reserved ranges, nor a single-label or `localhost`/`.local`/`.internal` name.
  **Every** address the name resolves to (DNS-over-HTTPS) must be public. Else **400** `bad_url`
  or `url_not_public`.
- The card is fetched from `{url}/.well-known/agent-card.json` (or `url` itself when it already
  ends in `agent-card.json`). Redirects (at most 3) are checked like the first URL. A fetch has
  5 s and 64 KiB. Failures are **502** `dns_failed`, `fetch_timeout`, `too_many_redirects`,
  `fetch_failed` or `card_unavailable`, and **422** `card_too_large`.
- The card must be an A2A 1.0 Agent Card with a name and at least one interface, and each
  interface URL must pass the same URL check (**422** `bad_card`).
- A signed card (A2A §8.4: JWS over the RFC 8785 form of the card without `signatures`) must
  verify (**422** `bad_signature`): ES256, EdDSA (Ed25519) or RS256 (2048 bits or more); the key
  comes from the header's `jku` or else `{origin}/.well-known/jwks.json`, which must be on the
  card's own origin, by `kid`; a `crit` header is refused. The key that verified is pinned.

**Relayed agents** (M2B-018): a `byo` agent on the user's own network is added with
`via_machine_id`, one of the org's machines (else **404**; revoked: **409** `machine_revoked`;
any other kind: **400**). Its URL must be at or under one the machine lists in
`capabilities.relays` (the owner approves it on the machine with `sm relay add`, tunnel.md
§3.9), else **403** `not_relayed`. The public-address rule above does not apply, `http` is
allowed when the listed URL is `http`, and every fetch (the card, refreshes, and the agent's
JSON-RPC calls from §5.15) goes through that machine's tunnel and is checked against its list
again each time. A delisted URL stops working at the next fetch. Relay failures are **503**
`machine_offline`, **504** `timeout`, **403** `not_listed`/`relay_off`, **429** `too_many` and
**502** otherwise. The machine list (§5.1 `GET /v1/machines`) shows `capabilities.relays`.

Audited `agent.create` (with `relay_machine_id` and `relayed` in the detail).

**`POST /v1/agents/{id}/refresh`** (admin) `{ "force"? }` → 200 `{ "agent", "fetched", "changed" }`.
Only `byo` agents (else **400**). Inside the card's `max-age` (from `Cache-Control`, 1 h when
absent, at most a day, 0 for `no-store`/`no-cache`) the kept card stands and nothing is fetched,
unless `force`. Otherwise the URL is checked again, the `ETag` sent back (a 304 keeps the card),
and with a pinned key the new card must be signed by that `kid`: **422** `signing_key_changed`
(another key) or `card_unsigned` (no signature). A refused refresh keeps the old card. Audited
`agent.refresh` when it fetched.

**`DELETE /v1/agents/{id}`** (admin) → 200 `{ "deleted" }`. Audited `agent.delete`.

In dev runs only (the hub's dev fixtures on), `http` and `https` to a loopback address literal
are allowed too, for the live test's mock agent.

**`POST /v1/agents/{id}/messages`** (member) `{ "thread_id", "text", "message_id"? }` asks a `byo`
agent into one of the org's threads (M2-005; `crates/hub/src/a2a/ingest.rs`). `text` is at most
32 KiB; without `message_id` one is derived from the thread and the text, so a retried ask is the
same ask. The hub opens a task in the thread with the caller's `UserMessage`, sends the agent
`SendStreamingMessage` (or `SendMessage` when its card says `capabilities.streaming: false`) to
the card's JSON-RPC 1.0 interface, with `A2A-Version: 1.0` and `A2A-Extensions`, and appends what
comes back as TurnEvents (the mapping in `a2a-ext.md`, read backwards). Every call is URL-checked
again first, redirects are not followed, a call has 30 s to answer and a stream 120 s between
chunks. A dropped stream is resubscribed (`SubscribeToTask`, up to 3 times); each item is
appended at most once (by `ext/seq`, else by its content), and a leading `Task` is reconciled,
not appended again. The answer comes once the task has ended or waits on input:

- **200** `{ "task_id", "remote_task_id", "state": "ended" | "waiting" | "open", "events",
  "resubscribes", "push" }`. `push` is true when the agent was handed a push config and the task
  is still open: its later updates come to the push webhook below.
- **200** `{ "task_id", "state": "already_asked" }`: the same ask again; nothing is appended and
  the agent is not called.
- **502** `{ "task_id", "state": "failed", "error" }`, where `error` is `agent_timeout`,
  `agent_unreachable`, `agent_error` (a JSON-RPC error), `agent_bad_answer`,
  `agent_stream_dropped` or `append_failed`. The task is ended with a `RunError`, so the thread
  is free for the next ask.
- **409** `not_outside` (not a `byo` agent), `thread_busy` (another task is running), **404** (no
  such agent or thread in the org), **400** `bad_request`.

Audited `agent.message`.

**Push webhook** (M2-006; `crates/hub/src/a2a/push_in.rs`). When the card says
`capabilities.pushNotifications: true` and `streaming: false`, the ask sends
`configuration.taskPushNotificationConfig` with `SendMessage`: `url`
`{origin}/a2a/push/{config_id}`, `id` the config id and a `token` (`smp_` and 64 hex) made for that
one task; the hub keeps only its SHA-256. The agent posts each later update there:

**`POST /a2a/push/{config_id}`** (no session; header `X-A2A-Notification-Token`) with one A2A stream
item (`{ "task" }`, `{ "message" }`, `{ "statusUpdate" }` or `{ "artifactUpdate" }`, or a bare
Task), at most 96 KiB (one Queue message).

- **202** `{ "queued": true }`: the token matched (compared in constant time) and the push is on
  the Queue `sm-hub-a2a-push-in`. Its consumer drops a push about another task than the agent's,
  reads the rest with the task's saved reader (each item at most once, by `ext/seq`, else by its
  content), and appends through the Thread DO's exact-once append. A push that comes before the
  ask has read the agent's first answer is retried.
- **401** `unauthenticated` (token missing or wrong), **404** (no such config), **410**
  `push_closed` (the task ended or the ask failed: the config is closed and its token no longer
  works), **413** `too_large`, **400** `invalid_request` (not a stream item), **429**
  `rate_limited` with `Retry-After` (600 pushes per 60 s per agent, `RATE_LIMIT_A2A_PUSH`).

### 5.17 UI profile

The person's synced UI (docs/ux/standard.md §11): the declarative files of
`~/.config/laelaps/ui` (settings, keys, themes, layouts, commands) as one JSON document per
user, which `laelaps ui push` uploads and the web and phone apps load after sign-in. Its format is
`ui/schema/profile.json` (JSON Schema 2020-12, with one schema per file beside it); the built-in
values are `ui/schema/defaults/`. Any signed-in role, its own profile only: the user comes from the
session, so there is no user id in the path. Mods (§11.4) are code and never part of it. Like the
A2A routes, these are served by the A2A Worker; the hub hands them on unchanged.

**`GET /v1/ui/profile`** → 200 `{ "profile", "version", "updated_at_ms", "etag" }` with `ETag:
"<etag>"` and `Cache-Control: private, no-cache`; **304** (no body) when `If-None-Match` names the
current `etag`; **404** when none is stored (the client uses the defaults). `version` counts the
pushes since the last reset; `etag` is the first 16 bytes of the SHA-256 of the stored document,
hex.

**`PUT /v1/ui/profile`** (body: the profile, at most 256 KB) → 200 `{ "version", "updated_at_ms",
"etag" }`. Optional `If-Match: "<etag>"` (one entity tag, or `*` for "whatever is stored"): the
push applies only over that version, else **412
`precondition_failed`** (so two computers pushing do not silently overwrite each other). A profile
with problems is **422 `invalid_profile`** and nothing is stored:

```json
{
  "error": "invalid_profile",
  "message": "the UI profile has 2 problems; fix each one (path is a JSON Pointer into the profile) and try again",
  "errors": [
    { "path": "/themes/pale/cssVars/light/muted-foreground",
      "message": "light: muted-foreground (#aaaaaa) on background (#ffffff) is 2.32:1; text needs at least 4.5:1. Make muted-foreground darker or background lighter" },
    { "path": "/layouts/main/home/groups",
      "message": "home.groups must list {\"id\": \"needs_you\"}: Needs you cannot be hidden (move it, but keep it)" }
  ]
}
```

Every problem is listed, each with a JSON Pointer (RFC 6901; `""` is the whole document). Besides
the schemas, the hub refuses: a theme whose text tokens (`foreground`, `muted-foreground`,
`attention`, `working`, `destructive`) fall below 4.5:1 on `background`, `sidebar` or `raised`
(and each `*-foreground` on its surface: card, popover, sidebar, sidebar-accent, secondary, accent,
primary; `attention` on `attention-bg`; `foreground` on `diff-add` and
`diff-del`), or whose `ring` falls below 3:1 on those surfaces, in either appearance, with the
theme laid over the defaults (`ui/schema/defaults/theme.json`, a copy of the app's `ui/theme.json`) and translucent colours drawn over the page first; a colour it
cannot read; a layout without a visible Needs you; settings naming a theme or layout the profile
lacks; two commands on the same keys, or `command:<id>` naming no command; and any string or key
shaped like a secret (a hub token, a bearer token, a private key, a vendor API key, a JWT, a long
hex or base64 blob). A body over 256 KB is **413 `too_large`** with the same `errors` list.

**`POST /v1/ui/profile/check`** (body: the profile) → 200 `{ "ok": true, "errors": [] }` or the
same 422/413 as the PUT. Stores nothing: `sm ui check` and an agent use it to ask the hub.

**`DELETE /v1/ui/profile`** → 200 `{ "deleted": true }` (`false` when there was none): back to the
defaults ("Reset my UI profile").

PUT and check have their own per-caller limit, 30 per 60 seconds (`RATE_LIMIT_UI_PROFILE`, keyed
like §4's): past it **429 `rate_limited`** with `Retry-After: 60`.

**`GET /v1/ui/schema/{file}`** (no session) → 200 the JSON Schema (`application/json`, with an
`ETag`). Files: `settings.json`, `keys.json`, `theme.json`, `layout.json`, `commands.json`,
`profile.json`. These are static files (copied from `ui/schema/` with the app), not Worker
routes, so an unknown name gets the static site's answer, not a JSON 404.

**Change notification.** The hub has no per-user event channel (subscriptions are per thread), so
a push does not reach other open clients by itself. Clients re-fetch on focus and every few
minutes with `If-None-Match`, which costs a `304` while nothing changed. The nsh app
(`ui/config/profile.ts`) does so after sign-in, when it comes back to the front and every 5
minutes while in front, and keeps the last `200` (profile and `etag`) to apply at the next launch;
a `404` puts the defaults back and forgets that copy. A layout's keys include `session`
(`meta`, `approvalSheet`) and `machine` (`row`), as `ui/schema/layout.json` has them.

### 5.18 Cloud workspaces

M4-002 (repos: M4-003; launch with a task: M4-007b; a copied Claude login: M4-008c). Served by the A2A Worker; the hub forwards these paths (docs/spikes/hub-size.md).

| Route | Auth | Answer |
| --- | --- | --- |
| `POST /v1/workspaces` `{name, image?, instance?, egress?, sleep_after_ms?, credentials?, repos?, github?, task?, login_from?, copy_setup?, test_model?, credential_check?, fork_from?, build?}` | admin; audited `workspace.create` (and `thread.create` for a task's thread, `workspace.login_copied` for a copied login, `workspace.setup_copied` for copied settings, `workspace.forked` for a fork's files) | `201 {workspace, runner, thread_id?, task_id?, launch_error?}` started, or `429 {error: "queued", position, workspace}` |
| `POST /v1/workspaces/early` `{a create's body, without name and task}` | admin; audited as a create (`"early": true`) | `200 {early: "started" \| "kept" \| "not"}`, below |
| `DELETE /v1/workspaces/early` | admin | `{let_go}`: whether one waited |
| `POST /v1/workspaces/{id}/early-wake` | the workspace's owner; audited as a wake with `"trigger": "typing"` | `{asked}`, at once: false for one that a message wouldn't wake |
| `GET /v1/workspaces` | viewer | `{workspaces: [...]}`, newest first, archived left out |
| `GET /v1/workspaces/{id}` | viewer | one workspace |
| `POST /v1/workspaces/{id}/start` | admin (a workspace with `login_from`: its owner) | as create: `201` (with `thread_id` and `task_id` when it launches the workspace's task) or `429` |
| `DELETE /v1/workspaces/{id}` | admin; audited | stops the sandbox, revokes its credential, archives the workspace |
| `GET /v1/workspaces/{id}/signins` | the workspace's owner (M7-012c) | `{claude, chatgpt, checked_at}`, below |

A workspace is `{workspace_id, name, status, instance, egress, egress_downloads, run_state, image_tag, created_at,
repos, machine_id, launch_thread_id, owner_user_id, login_from, borrows_chatgpt, copies_setup,
claude_api_key}`.
`owner_user_id` is who made it (M7-012c): only they may open its terminal or read its sign-ins. `machine_id` is its sandbox
machine (the runner's, and the host of its threads); `launch_thread_id` is the thread of the task
it was launched with, or `null`; `login_from` the workspace whose Claude login it copies (M4-008c),
or `null`; `borrows_chatgpt` whether it also borrows that workspace's ChatGPT session (M4-009b);
`copies_setup` whether each start also copies that workspace's settings files (M4-008d);
`claude_api_key` whether it has a credential binding on `api.anthropic.com`, a Claude API key that
oh-my-pi and Teumi run Claude models on (M4-009d, below), and so never the Claude plan's sign-in.

- `instance`: `lite`, `basic`, `standard-1`, `standard-2` (default), `standard-3` or
  `standard-4`; anything else is `400`.
- `egress`: up to 64 lowercase hostnames the workspace may reach. Stored as given (duplicates
  dropped); none are added and an empty list is allowed. The sandbox starts with
  `enableInternet: false`; the outbound handler (M4-004) lets these hosts through. The entry
  `@claude-code` (M4-008b) stands for Claude Code's hosts, `api.anthropic.com`, `claude.ai` and
  `platform.claude.com`, for a person's own sign-in to Claude Code in the workspace terminal
  (below; docs/ops/harness-login.md). The entry `@openai` (M4-009a) stands for `api.openai.com`,
  `auth.openai.com` and `chatgpt.com`, for the ChatGPT sign-in of Codex, oh-my-pi and Teumi in
  the terminal and their work (docs/ops/agents-in-workspaces.md). A preset's hosts count toward
  the 64.
- `egress_downloads` (read only): the hosts every cloud workspace may download from (`GET` and
  `HEAD`) though its `egress` does not name them: `registry.npmjs.org`, `index.crates.io`,
  `static.crates.io` and `nsh.dev`. A host that `egress` names keeps what that allows.
- `image`: a registered image tag (M4-001); without one the org's default version.
- `run_state`: `queued`, `running` or `stopped`. Admission sums the vCPU and memory of every
  running cloud workspace of the account against `ACCOUNT_VCPU_LIMIT` and
  `ACCOUNT_MEMORY_MIB_LIMIT` (the A2A Worker's vars; defaults 1,500 vCPU and 6 TiB, Cloudflare's
  account limits). A start that does not fit, or that has others queued ahead of it, waits:
  `429` with `position` (1 is next). `POST .../start` asks again. A workspace asleep (M0-011)
  still counts until it is stopped: `running` says it was started, not that it runs now. Its
  machine's `presence` (§5.1, `machine_id`) says that, and since when it is away.
- The runner machine is the workspace's sandbox machine (`machines.kind` `sandbox`, M1A-016).
- `credentials`: bindings to store before the first start, an object of binding id to a binding
  body as below. A bad one refuses the whole create (nothing is written).
- `repos` (M4-003): the GitHub repos the workspace is made from, 1 to 10 of
  `{repo: "owner/name", branch?, issue?}`; missing or `null` is none (`[]` when read back). No
  repo twice (compared case-insensitively; a trailing `.git` on the name is dropped). `owner` is a
  GitHub login (letters, digits, single hyphens, 1-39), `name` 1-100 of `[A-Za-z0-9._-]` and not
  `.` or `..`; `branch` a branch name git takes (no `..`, `@{`, whitespace, control characters or
  `~^:?*[\`, not starting with `-`, `/` or `.`, not ending with `/`, `.` or `.lock`, at most 200);
  `issue` a positive issue number. `400` otherwise, and nothing is written. Read back, each entry
  also has `dir`, the directory under `/workspace` it is cloned into (the repo's name, or
  `owner-name` when two chosen repos share a name), and `work_branch`, `sm/<slug>` with the slug
  from the workspace's name (lowercase `[a-z0-9-]`, at most 40; the workspace id when the name
  gives none). A workspace that builds an idea's brief (`build`, §5.21) has
  `sm/build-<brief>-<piece of its id>` and the number in `brief`: a branch of a public repo can be
  read by everybody, and an idea is private. Repos add `github.com` and `api.github.com` to `egress` (still at most 64). The
  runner gets the list as `SM_REPOS` at every start and wake, clones each repo not yet there
  (`git clone [--branch <branch>]`, then `git checkout -B <work_branch>`), leaves an existing
  clone as it is, and reads the issues into the first prompt. A clone that fails is reported
  (the runner's `repos/repos.json`) and the others go on. When a run finishes successfully the
  runner pushes each changed repo and opens one draft pull request per repo (M6-001, §5.2d).
- `github` (M4-003): a binding `source` (below) for the repos' GitHub token; needs `repos`. It
  writes, per repo n (in the order given), `github-git-<n>` for `github.com` paths
  `/<owner>/<repo>.git/*` and `/<owner>/<repo>/*` (git's smart HTTP: `info/refs`,
  `git-upload-pack`, `git-receive-pack`) as `authorization: Basic {basic:x-access-token}`, and
  `github-api-<n>` for `api.github.com` `/repos/<owner>/<repo>/*` as `Bearer {}`: the token goes
  to those repos and no others. A `credentials` id that clashes with these, or more than 32
  bindings in all, is `400`. Without `github` no binding is written: public repos still clone and
  a private one fails and is reported. `"github": "github_app"` (M6-001b, the recommended
  source) uses the hub's GitHub App instead of a stored token: at every start and wake the hub
  mints one installation token per repo owner, for exactly that owner's chosen repos, with
  `contents: write`, `pull_requests: write`, `issues: read` and `metadata: read`, and each
  binding gets its owner's token. Tokens last an hour; the Workspace Worker's outbound handler
  asks the A2A Worker for fresh ones before they run out (with a refresh grant that holds only
  for the workspace's current sandbox credential: until its next start, wake or stop, at most
  12 hours). With the app not configured on the A2A Worker (`GITHUB_APP_ID`,
  `GITHUB_APP_PRIVATE_KEY`; docs/ops/github-app.md) the start is `503 not_configured`; with an
  owner where the app is not installed, or a repo it cannot reach, `409 conflict`. Either way
  nothing starts and no sandbox credential is minted. No token is stored, logged, audited or
  returned. Before anything is written (M6-001c), each chosen repo must be one the creator's own
  connected GitHub accounts (§5.19) can push to (`GET /repos/{owner}/{repo}` with their user
  token answers `200` with `permissions.push: true` for at least one of them); otherwise `403
  forbidden` naming the repo and saying to connect a GitHub account that can push to it or to
  install the app on it. A GitHub failure there is `502 upstream_error`. Other sources are not
  checked this way.
- `task` (M4-007b): the workspace's first task, `{prompt, files?, title?, agent?,
  permission_mode?, model?}`; missing or `null` is none. `prompt` is text of 1 to 32 KiB (32,768 bytes),
  not blank; `files` (M7-019) at most 10 file parts as `POST /v1/attachments` (§5.6) answered them,
  sent after the prompt's text; `title`
  1-200 characters (trimmed); `agent` a harness id of 1-128 `[A-Za-z0-9_:.-]`, default `teumi`
  (M4-009f, with or without `login_from`; `POST /v1/threads` has no default). The image's agents are
  `claude-code`, `omp`, `codex` (`codex-acp`) and `teumi` (`teumi acp`, M4-009a); the app's
  New task offers these four; `permission_mode` one of
  `plan`, `default`, `acceptEdits`, `bypassPermissions` (default `default`, capped by the runner's
  own mode as for any thread); `model` (APP-007) the model it starts with, 1-128 `[A-Za-z0-9_:.-]`, by
  the agent's own name for it (§5.2). Anything else is `400` and nothing is written. A `teumi` task (the
  default) runs on the copied Claude token (`login_from`), a borrowed ChatGPT sign-in (M4-009b) or
  a Claude API key bound on `api.anthropic.com`, and on nothing else: without one of them the
  create is `400` ("Teumi needs a sign-in to run on ...", naming what to sign in to) and nothing is
  written. A `claude-code` or `omp` task with `login_from` needs nothing more, nor does a `codex`
  or `omp` task on a workspace that borrows its source's ChatGPT session; any other task needs a
  model key: a `credentials` binding on `api.anthropic.com`, `api.openai.com`, `openrouter.ai` or
  `generativelanguage.googleapis.com`; without one the create is `400` and nothing is written.
  Once the workspace is
  started, the hub makes a thread on its sandbox machine (`machine_id`) exactly as
  `POST /v1/threads` (§5.2) would, the caller as author: workspace `{path: "/workspace", spawn:
  "same_dir"}` and the prompt as its first task. The `dispatch` waits in the machine's queue
  until the runner's `hello`, as for any offline machine. The answer adds `thread_id` and
  `task_id`. A queued workspace (`429`) keeps the task, and the `POST .../start` that admits it
  makes the thread (and answers with its ids); later starts make none. The thread and task ids
  are derived from the workspace, so a retried launch reaches the same thread. A launch that
  fails after the start leaves the workspace running with its task kept and answers `201` with
  `launch_error: {error, message}`; stopping and starting the workspace tries again. In the
  sandbox, the runner holds the thread's first prompt until the repos are cloned (at most 10
  minutes; past that it goes on and the prompt says so), and puts the issue seed (from the
  repos' `issue`s) before the launch thread's first prompt, once. Every start and wake of a
  workspace with a task gives the runner the launch thread's id as `SM_LAUNCH_THREAD`, beside
  `SM_REPOS`; a workspace made without one has none, and its seed goes to its first task.
- `login_from` (M4-008c, docs/ops/harness-login.md): the id of another cloud workspace whose Claude
  login this one starts with, Sprite-style, so its tasks run the unmodified Claude Code on the
  owner's own Claude plan with no model key. Missing or `null` is none. The source must be a cloud
  workspace of the caller's org, not archived (`404`), that the caller owns (`403`: a login is its
  owner's alone), and must hold a Claude token made with the terminal's `setup-token` program
  while it is running or asleep (`409` with what to do; the source's Workspace DO answers only
  yes or no). Claude Code's hosts (`@claude-code`) are added to `egress`. The hub stores only
  the id. At every start (not at a wake: the token is in the
  sleep backup) the Workspace Worker copies the token file, and nothing else of the source's
  Claude config dir, from the source's container or sleep backup into the new container through
  its own R2 bucket, before the task launches; the hub, the A2A Worker, D1 and the logs never see
  it. Each copy is audited `workspace.login_copied` `{from}` (ids only). A workspace with
  `login_from` is its owner's alone: only they may start it (`403`), start threads on its sandbox
  machine (`403`), or open its terminal; a start whose source is gone is `409`. On any cloud
  workspace's sandbox machine, a thread with `agent: "claude-code"` is the workspace owner's only
  (`403`), since it runs on their login.

  M4-009b (docs/ops/agents-in-workspaces.md, "Borrowing a ChatGPT sign-in"): when the source also
  holds a ChatGPT sign-in of its own (`program=codex-login` in its terminal), the new workspace
  borrows that session for Codex, oh-my-pi and Teumi (`borrows_chatgpt: true`), and OpenAI's hosts
  (`@openai`) are added to `egress`. What the source must hold follows the task's agent:
  `claude-code` the Claude token, `codex` the ChatGPT sign-in, `omp` or `teumi` (the default)
  either one (they run Claude models on the copied token), no task either one
  (`409` with what to do). The copy never holds the session's
  real refresh token: at every start the source (woken if asleep) makes the copy's files with a
  placeholder, `laelaps-borrowed:<source id>`, in its place, and the copy's outbound handler sends
  each refresh that carries it to the source's Workspace DO, which alone refreshes against OpenAI
  (one at a time, an answer with 10 minutes or more left lent again) and writes the rotated tokens
  back into its own container before it answers. The placeholder anywhere else is refused (`400`).
  Every refresh asks the A2A Worker (`POST /internal/workspaces/{source}/borrow`, the Workspace
  Worker only) whether the copy is still its owner's copy of a live source: an archived source
  (`409`) or another owner (`403`) stops its refreshes. The audit's `workspace.login_copied` adds
  `chatgpt: true`. In a borrowing copy the terminal refuses `codex-login`, `omp-login` and
  `teumi-login` (`400`: sign in on the source); `codex-status` and `teumi-status` still run.

- `copy_setup` (M4-008d, docs/ops/harness-login.md "Copy my setup"): `true` or `false`, missing or
  `null` is `true` with `login_from` and `false` without; `true` without `login_from` is `400`, and
  so is anything but a boolean. With it, every start of the workspace also copies the source's
  settings files (Claude Code's `settings.json` without its auth keys, `CLAUDE.md`, agents,
  commands, skills and output styles; git's config; Codex's, oh-my-pi's and Teumi's settings, by
  the runner's allowlist), never a credential, through the Workspace Worker as the token is; from
  an asleep source only Claude Code's. Best effort: the start's `runner.setup` is `{copied: true,
  files, skipped}` (counts only) or `{copied: false}` (an image or source that cannot make the
  copy), and a copy is audited `workspace.setup_copied` `{from, files, skipped}`. The answer's
  `runner` has no `setup` without `copy_setup`.
- `test_model` (M7-017): `true` runs the task's Teumi on Teumi's built-in test model (`mock`): no
  model, no sign-in or key, nothing paid. For checking the whole path: start, a file write, the
  commit and draft pull request, sleep and wake. Teumi only (`task.agent` `teumi` or none; else
  `400`); missing, `null` or `false` is off. Kept on the workspace (`test_model` in its JSON) and
  given to its runner as `SM_TEST_MODEL=1` at every start and wake. The app marks its tasks
  "Test model".
- `credential_check` (M4-014f): `false` turns the credential check off for this workspace, the
  creator's choice: no commit check in the workspace (`SM_CREDENTIAL_CHECK=off` for the runner and
  its agents) and no push check in its outbound handler (`credentialCheck: false` in every start
  and wake). Missing, `null` or `true` is on; anything else is `400`. Kept on the workspace
  (`credential_check` in its JSON). The AGENTS.md and CLAUDE.md check (M4-014e) is separate and
  stays on. The web terminal still runs the commit check.

- `fork_from` (M4-013a, docs/ops/harness-login.md "Fork a workspace"): the id of another cloud
  workspace of the caller's own, in the org and not archived (`404` otherwise, `403` if it is
  someone else's, `400` if not an id). Every start of the new workspace first copies that
  workspace's project files (`/workspace`) and kept tools folder (`/home/harness/.local`): from
  its container if it runs (backups made for the fork and deleted after), from its own sleep
  backups if it sleeps; a stopped source fails the start (`409`). The runner waits until they are
  restored. No sign-in, setting or task history comes with the files: give `login_from` (and
  `copy_setup`) too for a full copy of the computer, and `repos`/`github` as for any workspace so
  its repos get their GitHub credential (the app sends the source's). Its clones go on the fork's own
  `work_branch`, uncommitted changes included. The answer's `runner.forked`
  is `{dirs}`; the workspace's `fork_from` names the source; a fork is audited `workspace.forked`
  `{from, dirs}`. Only its owner may start it again.
- `build` (APP-001): `{idea, number}`, a brief of the caller's that has no task yet (§5.21); anything
  else is `404`. The workspace's first task becomes that brief's, for good. A create that fails leaves
  the brief as it was.

- **The Claude plan or a Claude API key, never both** (M4-009d, docs/ops/agents-in-workspaces.md,
  "Claude models on a Claude API key"). The outbound handler sets a binding's header on its host
  over the request's own, so a key bound on `api.anthropic.com` would turn Claude Code's plan
  requests there into API-key requests. A create with a `credentials` binding on
  `api.anthropic.com` is `400` together with `login_from` (the plan's copy and the ChatGPT borrow:
  a workspace on the key copies and borrows no sign-in), and with a `task` whose `agent` is
  `claude-code` (the A2A route checks it before it asks the source's Workspace DO anything);
  nothing is written. `PUT .../credentials/{binding}` on `api.anthropic.com` is `400` on a
  workspace with `login_from` or a pending `claude-code` task, and `409` when the workspace's own
  Workspace DO holds a saved Claude sign-in (`setup-token`; `502` when it cannot say). The
  terminal of a workspace with such a binding refuses `login`, `setup-token`, `claude` and
  `continue` (`400`). Every start and wake of it gives the runner `SM_EDGE_KEYS=anthropic` (a
  provider's name, never a key), and the runner then gives `omp` and `teumi` the placeholder
  `ANTHROPIC_API_KEY` that the outbound handler replaces with the bound key, `omp` on
  `--model anthropic/claude-opus-5-5` and Teumi on its `anthropic` provider. The app binds
  `{host: "api.anthropic.com", paths: ["/v1/*"], header: "x-api-key", source:
  "org_credential:anthropic-key"}`, an `agent_api_key` the owner saved once (§5.12).

#### Sign-ins (M7-012c)

**The early start** (M7-020). `POST /v1/workspaces/early` starts the workspace of a task that its person
still types: the body is checked as a create's, and the container, the copied sign-ins and the clones are
made. It has no thread and no agent, runs no model, pushes nothing, and is in no list until a task has it.
Each person has one at a time: the same request again keeps it (`kept`), another one replaces it. `not`:
none was started, as the account is full, the person's typing started eight in ten minutes, or the default image's runner
can't take the task's branch. A
`fork_from` or a `build` is `400`. The next `POST /v1/workspaces` of the same person gets it when all but
the name and the task is the same, and answers as any create does; the runner then fetches and makes the
work branch, named after the task, from the newest commit before the agent starts (its `hello` lists the
feature `launch_branch`; the workspace of a runner without it is never given). Audited
`workspace.early_taken` `{name, task, ahead_s}`. One that no create took is deleted, as `DELETE
/v1/workspaces/{id}` does, five minutes after it was last asked for, or sooner: when another replaces it,
the create was for something else, a key or sign-in changed, or `DELETE /v1/workspaces/early` says the
words are gone.

`POST /v1/workspaces/{id}/early-wake` wakes a sleeping workspace for a message that its owner still types,
as the message would (one wake a sleep), and keeps one that is up from sleeping. If no message follows, it
sleeps again by its usual rule, with its backups.

`GET /v1/workspaces/{id}/signins` answers which sign-ins a workspace keeps, for the app's New
workspace page ("Sign-ins": Claude, ChatGPT, GitHub): `{claude: bool, chatgpt: bool, checked_at:
ms | null}`. `claude` is the saved Claude sign-in that tasks and `login_from` copies use (the
terminal's `setup-token` file), `chatgpt` the workspace's own ChatGPT sign-in (`codex-login`, the
one copies borrow), `checked_at` when the Workspace DO last looked (now, while it runs; at its last
sleep while asleep; `null` if never). The Workspace DO's `loginStatus` answers, yes or no only;
nothing secret is returned and nothing is audited. Only the workspace's owner (`403` for anyone
else in the org; `404` for another org's, a missing or an archived one); `502 sandbox_error` when
the Workspace DO cannot say. A stopped workspace keeps none (its sign-ins went with the container).
The app keeps the sign-ins in one workspace (`home`, made by its first "Sign in" with both
`@claude-code` and `@openai`, started when stopped), opens its terminal on `setup-token` or
`codex-login`, reads this again on the way back, and sends that workspace as `login_from`. Every
workspace the app makes has both presets in `egress`, whatever its task's agent, and a task names
its agent (`claude-code` unless another is picked).

#### Terminal: sign in to Claude Code (M4-008b)

The workspace's owner signs in to Claude Code with their own Claude account inside the
workspace, and runs it there (docs/ops/harness-login.md, which quotes the terms). Laelaps never
sees, stores or forwards the resulting token: Claude Code keeps it in the `harness` user's
`~/.claude`, which the workspace's sleep backup keeps with the workspace.

| Route | Auth | Answer |
| --- | --- | --- |
| `POST /v1/workspaces/{id}/terminal-ticket` | the workspace's owner (session token) | `201 {ticket, expires_at}`: one use, 60 s, for a browser |
| `GET /v1/workspaces/{id}/terminal?program=&cols=&rows=[&ticket=]` | the workspace's owner (session token, or the ticket); audited `workspace.terminal` with the program | `101`, a WebSocket |

- Only the person who made the workspace (`owner_user_id`) may open it: anyone else in the org is
  `403`, another org's or an archived workspace `404`. A sign-in there is that person's own.
- `program`: `login` (default, `claude auth login`), `setup-token` (M4-008c: `claude setup-token`
  run inside the sandbox by `sm claude-setup-token`, which keeps the printed token out of the
  terminal and saves it to `/home/harness/.claude/laelaps/oauth-token`, mode 0600, for tasks and
  copies), `status` (`claude auth status --text`, with that token if there is one), `claude` (a
  session in `/workspace`, on that token if there is one), `continue` (`claude --continue`),
  `logout` (`claude auth logout`) or `forget-token` (deletes the token file); and the other
  agents' ChatGPT sign-ins (M4-009a, docs/ops/agents-in-workspaces.md): `codex-login`
  (`codex login --device-auth`), `codex-status` (`codex login status`), `omp-login`
  (`omp login openai-codex-device`), `teumi-login` (`teumi auth login --provider chatgpt`) and
  `teumi-status` (`teumi auth status`), with `HOME=/home/harness`,
  `CODEX_HOME=/home/harness/.codex` and nothing of Claude Code's (no `CLAUDE_CONFIG_DIR`, no
  token). None signs in to a Claude plan. Their sign-ins stay in the harness user's home, in the
  sleep backup, never in a checkpoint; a `login_from` copy borrows the session without its real
  refresh token (M4-009b, above) and refuses the three sign-in programs. Fixed commands, never a shell
  line; anything else is `400`. `cols` 10-500 (default 80), `rows` 10-200
  (default 24). The program runs as `harness` in a pseudo-terminal with
  `CLAUDE_CONFIG_DIR=/home/harness/.claude`, updates and optional telemetry off.
- Frames: binary from the client is keystrokes; text from the client is JSON,
  `{"t":"in","data":"..."}` (keystrokes as text) or `{"t":"resize","cols":N,"rows":N}`. The
  server sends output as binary frames, then `{"t":"exit","code":N}` and closes. Closing the
  socket ends the program. While bytes flow the workspace stays awake.
- The workspace needs Claude Code's hosts in `egress` (`@claude-code`; `@openai` for the other
  agents' programs) and the workspace must be running (`409` otherwise). No credential binding
  may name `claude.ai`, `claude.com`, `platform.claude.com`, `console.anthropic.com`,
  `sso.claude.com`, `auth.openai.com` or `chatgpt.com` (`400`). A workspace with a model key
  bound on `api.anthropic.com` has no Claude Code sign-in: its terminal refuses `login`,
  `setup-token`, `claude` and `continue` (`400`, M4-009d).

#### Credential bindings (M4-004)

A workspace's keys never enter its sandbox: the Workspace DO's outbound handler adds them to
the sandbox's HTTPS requests at the edge. A binding names the credential, the host, the path
prefixes and the header; it never holds a value, and no answer returns one.

| Route | Auth | Answer |
| --- | --- | --- |
| `GET /v1/workspaces/{id}/credentials` | admin | `{credentials: [binding, ...]}` by id |
| `GET /v1/workspaces/{id}/credentials/{binding}` | admin | `{credential: binding}` |
| `PUT /v1/workspaces/{id}/credentials/{binding}` `{host, paths, header, format?, source}` | admin; audited `workspace_credential.set` | `201` created or `200` replaced, `{credential}` |
| `DELETE /v1/workspaces/{id}/credentials/{binding}` | admin; audited `workspace_credential.delete` | `{deleted}` |

A binding is `{id, workspace_id, host, paths, header, format, source, created_at_ms,
updated_at_ms}`. `{binding}` is the admin's own name for it (1-64 of `[a-z0-9_.-]`), at most 32
per workspace.

- `host`: a lowercase hostname (not `hub.internal`). It is allowed out whether or not it is in
  `egress`.
- `paths`: 1 to 16 prefixes. `/a/b/*` matches `/a/b` and everything under it, `/*` every path,
  anything else that exact path. No `?`, `#`, `%`, `\`, whitespace, empty, `.` or `..` segments.
  GitHub is scoped by repo: `api.github.com` takes only `/repos/<owner>/<repo>...` and
  `github.com` only `/<owner>/<repo>...`, and neither takes an admin path (hooks, deploy keys,
  collaborators, invitations, environments, rulesets, transfer, pages, Actions / Dependabot /
  Codespaces secrets and settings, branch protection, `settings`). `400` otherwise.
- `header`: a header name, lowercased (`authorization`, `x-api-key`); not `host` or a hop-by-hop
  header.
- `format`: one line with exactly one placeholder: `{}` (the value as is) or `{basic:USER}`
  (base64 of `USER:value`, e.g. `Basic {basic:x-access-token}` for git over HTTPS). Default
  `Bearer {}` for `authorization`, else `{}`.
- `source`: `org_credential:<name>`, an org credential (§5.12; it must exist, else `404`),
  `secrets_store:<name>`, a Cloudflare Secrets Store secret the Workspace Worker reads through
  its binding `SS_<name with - as _>` (docs/ops/workspace-credentials.md), or `github_app`
  (M6-001b), a GitHub App installation token minted at each start and wake (above); a
  `github_app` binding is for `github.com` or `api.github.com` and its paths name repos of one
  owner (`400` otherwise). An org credential of kind `model_key` resolves to its Secrets Store
  name.

Every start and wake (`POST /v1/workspaces`, `.../start`, `.../runner`, `.../runner/wake`)
resolves the workspace's bindings and gives them to the outbound handler only: the Workspace DO
never stores, logs or returns them, and the sandbox's env and files never hold them. A change
takes effect at the next start or wake. A binding whose org credential is gone fails the start
(`409`); one that needs the master key, or the GitHub App, when the A2A Worker has none fails
it with `503 not_configured`. In the sandbox:

- requests to a host neither in `egress` nor bound are refused (`403`) and logged;
- on a bound host the sandbox's own `authorization`, `proxy-authorization` and the bound header
  are dropped, GitHub admin paths are refused (`403`, logged), and the header is set only over
  HTTPS on a matching path; redirects are handed back, never followed with the credential;
- an env value shaped like a key (`sk-ant-…`, `ghp_…`, `github_pat_…`, or a `*_API_KEY` that is
  not a placeholder) is refused by the Workspace DO (`400`);
- a GitHub App token is never sent after its expiry: within 5 minutes of it the outbound handler
  asks for fresh tokens (`POST /internal/workspaces/{id}/credentials/refresh` on the A2A
  Worker, through the Workspace Worker's `A2A` service binding, which the sandbox cannot reach),
  and a request whose token has run out with no fresh one gets `503`.

#### Checkpoints (M1A-012)

Each time a run settles (`RunFinished` with outcome `success`, or `interrupt`: the task waits on
an answer), the workspace's sandbox runner takes a shadow-git commit of each work tree under
`/workspace` (the workspace itself if it is a git repo, else each repo directory directly under
it; all under one ref `refs/sm/checkpoints/<thread>/<n>`, never touching the user's branches or
index) and asks the hub to back up `/workspace`. The hub calls the Workspace DO's `backup`
(`DirectoryBackup` to R2), records the checkpoint (D1 `checkpoints`, migration 0042) and answers
with the backup handle; the runner then sends a `Checkpoint` TurnEvent (turn-event.md §4.8,
kind `backup`) just before the `RunFinished`. Local mode takes no such checkpoint.

| Route | Auth | Answer |
| --- | --- | --- |
| `POST /v1/workspaces/{id}/checkpoints` `{thread_id, task_id, turn, label, git_ref?, commits?}` | the workspace's own sandbox machine credential (`Bearer smm_…`, live, not revoked; another workspace's machine is `403`) | `201 {checkpoint_id, backup_handle, checkpoint}` |
| `POST /v1/workspaces/{id}/checkpoints` `{name}` | admin; audited `workspace.checkpoint_create` | `201 {checkpoint}`: a named checkpoint |
| `GET /v1/workspaces/{id}/checkpoints` | viewer | `{checkpoints: [...]}`, newest first |
| `POST /v1/workspaces/{id}/checkpoints/{checkpoint_id}/restore` | admin; audited `workspace.checkpoint_restore` | `{restored: true, resync, checkpoint}` |

A checkpoint is `{id, workspace_id, thread_id, task_id, turn, label, name, git_ref, commits,
backup: {id, size}, created_at, restored_at}`; a named one has `thread_id`, `task_id`, `turn`,
`git_ref` and `commits` `null`.

- `label`: `task:<task_id> turn:<n>`, `n` counting the task's settles from 1 (kept across a
  runner restart or wake); a named checkpoint's is `name:<name>`. It is also the backup's name.
- `commits`: the shadow commit of each work tree, by its directory under `/workspace` (`.` for
  the workspace itself), at most 64. `git_ref` is absent when the workspace has no git work tree.
- Keep: the newest 20 unnamed checkpoints of each workspace. A turn checkpoint past that deletes
  the oldest unnamed ones' backups from R2 (the Workspace DO's `deleteBackup`) and their rows; a
  backup that cannot be deleted keeps its row and is tried again at the next prune. Named
  checkpoints are never pruned.
- A failed backup (the workspace stopped, the DO's error, no answer within 120 s) records
  nothing and never fails the turn: the runner sends the `Checkpoint` with the shadow commit alone
  (kind `shadow_git`, an id starting `cpl_`) when there is one, and a thread-scoped
  `Custom{name: "checkpoint_failed"}` with the reason (turn-event.md §4.8).
- Restore: `restoreBackup` of that checkpoint's handle into the running sandbox at `/workspace`
  (the sandbox must be running: `409 invalid_state` otherwise), then `restored_at` is set. A
  checkpoint of another workspace or another org is `404`. The re-sync: the hub writes
  `<checkpoint_id> <label>` to `/home/runner/.sm-restored` in the sandbox through the Workspace
  DO's `exec` (`resync` is `false`, logged, if that failed; the restore still stands). The runner
  reads that file before it hands a prompt to a harness, and the first prompt of each thread
  after a new restore starts with a note that the workspace was restored to that checkpoint, so
  the agent reads its files again. The shadow refs stay as they are; a restore does not reset
  the turn count.

### 5.19 Connected GitHub accounts and their repos

> M6-001c. Served by the A2A Worker (`github::accounts`); the hub forwards `/v1/github/*`. How the
> tokens are kept: docs/ops/github-app.md "Connected GitHub accounts".

A person connects GitHub accounts with the link of §5.7 (several, each a row: a personal account
and a work account, say). The New task screen lists the repos those accounts reach through
the Laelaps GitHub App, and workspace creation checks the creator's own access (§5.18 `github`).
Every route takes any member's session and answers for the caller's own accounts only.

| Route | Answer |
| --- | --- |
| `GET /v1/github/accounts` | `{accounts: [{id, login, connected}], install_url, master_key}` |
| `DELETE /v1/github/accounts/{id}` | `{removed: true, id}`; audited `github.account.remove`; another person's or unknown id → `404` |
| `GET /v1/github/repos` | `{accounts, installations, repos, install_url, master_key, truncated}` (below) |
| `POST /v1/github/repos` `{owner, title}` | member (APP-006): makes a private repo in the organization `owner`, named after `title` (`-2` and so on when taken) → `{repo, push}`; `push` is whether the caller's own GitHub account can push to it. `409 no_access` where `can_create` is not `true`, `409 name_taken`. Audited as `github.repo.create` |
| `GET /v1/github/branches?repo=owner/name` | `{repo, account_login, default_branch, branches: [names], truncated}`; none of the caller's accounts reaches it → `404`; not `owner/name` → `400` |
| `GET /v1/github/users/{login}` | admin (AUTH-010): `{id, login, name}`, who has that GitHub username now, for an invite; nobody → `404`; the caller has no connected GitHub account to ask with → `409 no_account` |

- `connected` is false when the hub keeps no usable token for the account (none was kept, GitHub
  refused it, or it no longer opens): the person reconnects it with the link. `master_key` is
  false when the hub has no master key, so no token can be kept. `install_url` is
  `https://github.com/apps/<slug>/installations/select_target` (install the app on another
  account or org), or `null` when the hub does not know the app's slug.
- `installations`: `[{id, account_login, owner, owner_type, repository_selection, manage_url,
  can_create}]`,
  each installation once (`account_login` is the first connected account that sees it).
  `manage_url` is where its repos are chosen: `https://github.com/settings/installations/{id}`
  for a user, `https://github.com/organizations/{owner}/settings/installations/{id}` for an org.
- `repos`: `[{repo: "owner/name", owner, name, account_login, installation_id, private,
  default_branch, push}]`, sorted by `owner/name` (case-insensitive), each repo once:
  `account_login` is the connected account that reaches it, one with `push` when there is one.
  Each list is read 100 at a time, at most 10 pages per list; `truncated` says one was cut.
  An account whose GitHub calls failed has `problem` (a short reason) in `accounts`.
- A token within 5 minutes of its expiry is refreshed first. Tokens never appear in an answer,
  a log or the audit log.

### 5.20 Shared context

> CTX-001. Decisions, plans and ideas kept per project, and the note every new cloud task on the
> project starts with. Served by the A2A Worker (`context`); the hub forwards the paths. Off, and
> then `404`, unless the var `SHARED_CONTEXT` is `1` on the hub and the A2A Worker.

A project is a GitHub repo, `owner/name` in lower case. **Agents suggest and people keep**: every
route takes a person's session. Reading needs `viewer`, the rest `member`.

| Route | Answer |
| ----- | ------ |
| `GET /v1/context?project=owner/name` | `{entries}`, what is kept or waits before what is over, each newest change first, at most 500; without `project`, every project of the org |
| `POST /v1/context` | 201, the entry, kept at once (below) |
| `PATCH /v1/context/{id}` | the entry, after `{kind?, title?, body?, version?}` |
| `POST /v1/context/{id}/keep` | the entry: a suggestion becomes `kept`, with the same optional changes |
| `POST /v1/context/{id}/dismiss` | `{id, state}`: a suggestion is no longer listed, and is not suggested again under that title |
| `POST /v1/context/{id}/retire` | `{id, state}`: a kept entry leaves the note |
| `GET /v1/context/{id}/earlier` | `{wordings}`: what the entry said before, newest first |
| `DELETE /v1/context/{id}` | `{id, state: "erased"}`: the entry is deleted for good |
| `GET /v1/threads/{id}/context` | `{note, projects, entries}`: the exact note the thread started with (`null`: none) and the entries that came from it |

An entry: `{id, project, kind: "decision"|"plan"|"idea", state:
"suggested"|"kept"|"replaced"|"retired", title, body, by: {id, name}|null, agent, thread_id,
task_id, message_id, replaces, replaces_title, replaced_by, version, earlier, created_at_ms, updated_at_ms}`. `by` is the
person who kept it, `agent` the harness that suggested it. `replaces_title` is the title of the
kept entry that keeping this one would replace, for the person to see first.

- `POST /v1/context` takes `{project | thread_id, kind?, title, body?, thread_id?, message_id?,
  replaces?}`. With a `thread_id` and no `project`, the entry goes to the first repo of the
  thread's workspace. `kind` defaults to `decision`. `replaces` names a kept entry of the same
  project, which becomes `replaced`.
- A title is 1 to 200 characters on one line, a body at most 4,000. Text shaped like a key or a
  token is `400`.
- `version` in a change must be the entry's (`409 conflict` otherwise). A change that the entry's
  state does not take is `409` too.
- **The note.** A thread made on a cloud workspace with repos, by `POST /v1/threads` or by the
  workspace's launch task, gets a plain-text note of the kept decisions and plans of those repos in
  front of its first command. It is not in the transcript: `UserMessage` stays what the person
  wrote. At most 12,000 characters of entries: the newest in whole, then by title, then counted.
  A client's own `context` field is dropped. A first message that starts with `/` (a command of the
  harness) goes alone, and the note goes with the next one.
- **Suggestions.** The note asks the agent to end its last message with a fenced block
  `laelaps-context`, a JSON array of `{kind, title, body?, replaces?, project?}` (`replaces` is a
  number in the note). When a run ends well the hub stores at most three as `suggested`, with the
  thread, task, message and harness it knows itself. A suggestion is gone after 30 days.
- **Search during a task.** The fleet MCP server (`POST /mcp/fleet`) offers a read-only tool
  `context_search {query?}` while shared context is on: the ten newest kept entries, ideas
  included, of the repos of the calling thread's workspace that hold every word of the query. It
  reads the hub's own copy.

**Nothing is lost to a later change** (CTX-004). Shared context lives in Laelaps alone.

- Every wording an entry had stays: `earlier` counts them, and `GET /v1/context/{id}/earlier` answers
  `{version, kind, title, body, changed_by: {id, name}|null, changed_at_ms}` for each, `changed_by`
  being who changed it to the next one and `changed_at_ms` when. Triggers in the database write them,
  in the statement that makes the change. Going back is a `PATCH` with the old words.
- An entry that takes the place of another and the one it replaces change in one statement. Two
  people who replace the same entry get one replacement, and `409`.
- `POST /v1/context` with an `Idempotency-Key` that this person already saved an entry with answers
  that entry, and saves nothing.
- `DELETE /v1/context/{id}` takes the entry in any state, its earlier wordings and the stored notes
  that told a task about it. Whoever kept it can, and an admin; a suggestion, any member. The words
  a task was already told, or said itself, stay in that task. The database's own point-in-time
  copies hold them for up to 30 days, and the weekly copies for up to 8 weeks (docs/ops/dr.md).
- Every change is audited (`context.create`, `.edit`, `.keep`, `.dismiss`, `.retire`,
  `.erase`), without the words.

### 5.21 Ideas

> IDEA-001. An idea is a title and a page of words, and every version of it is kept. Served by the
> A2A Worker (`ideas`); the hub forwards `/v1/ideas` and `/v1/ideas/*`. Off, and then `404`, unless
> the var `IDEAS` is `1` on the A2A Worker. Not the entries of kind `idea` that shared context keeps
> per repo: those are one line each for an agent's note.

Every route takes a person's session. Reading needs `viewer`, writing `member`; every member and up
has the same rights over every idea of the org. Another org's idea is `404`.

| Route | Answer |
| ----- | ------ |
| `GET /v1/ideas` | `{ideas, next}`, newest change first, without `body` |
| `POST /v1/ideas` `{title, body}` | 201, the idea, at version 1 |
| `GET /v1/ideas/{id}` | the idea as it reads now |
| `POST /v1/ideas/{id}/versions` `{base, title, body}` | 200, the idea with these words; or `409` (below) |
| `GET /v1/ideas/{id}/versions` | `{versions, next}`, newest first, without `body` |
| `GET /v1/ideas/{id}/versions/{version_id}` | the version with its words |
| `DELETE /v1/ideas/{id}/versions/{version_id}` | what is left of the version: its words are deleted for good |
| `DELETE /v1/ideas/{id}` | `{id, deleted: true}`: the idea is hidden with all that is in it, for 30 days (IDEA-011) |
| `DELETE /v1/ideas/{id}?for_good=1` | for a deleted idea: the words of every version and its talks are gone at once; `409 not_deleted` for one that is there |
| `POST /v1/ideas/{id}/restore` | the idea, back as it was; `404` once its words are gone |
| `GET /v1/ideas?deleted=1` | `{ideas}` that can be brought back, the last deleted first: `{id, title, deleted}` |
| `GET /v1/ideas/{id}/talks` | `{talks}`, newest first, without `body` (IDEA-002) |
| `POST /v1/ideas/{id}/talks` `{title, body}` | 201, the talk |
| `GET /v1/ideas/{id}/talks/{talk_id}` | the talk with its words and its `sentences` |
| `DELETE /v1/ideas/{id}/talks/{talk_id}` | `{id, deleted: true}`: its words are deleted for good |
| `GET /v1/ideas/{id}/files` | `{files, deleted, reader, arriving}`: newest first, each with a link that opens it (IDEA-010), those that can be brought back, whether this hub turns recordings into text, and the caller's own files that are still arriving |
| `POST /v1/ideas/{id}/files?name=` with the bytes as the body, up to 20 MB | 201, the file |
| `POST /v1/ideas/{id}/uploads` `{name, mime_type, size?}` | 201, an upload: a file of up to 500 MB, sent in parts (IDEA-017) |
| `PUT /v1/ideas/{id}/uploads/{upload_id}?at=` with the bytes from there on as the body | the upload, with these bytes in it |
| `POST /v1/ideas/{id}/uploads/{upload_id}/finish` | the file; `409 unfinished` while bytes are missing. `{head?}`, base64, takes the place of the first bytes of a recording |
| `DELETE /v1/ideas/{id}/uploads/{upload_id}` | `{id, deleted: true}`: the rest does not come, and what is there goes |
| `GET /v1/ideas/{id}/files/{file_id}` | the file, with a fresh link |
| `GET /v1/ideas/{id}/files/{file_id}/content?exp&sig` | the bytes, or a part of them (`Range`); the link, no session |
| `DELETE /v1/ideas/{id}/files/{file_id}` | `{id, deleted: true}`: hidden for 30 days; after that, or with `?for_good=1` once it is deleted, its bytes are gone (`409 not_deleted` before) |
| `POST /v1/ideas/{id}/files/{file_id}/restore` | the file, back; `409 no_room` if the idea has 200 others |
| `POST /v1/ideas/{id}/files/{file_id}/read` | 202, the file: its recording is being turned into a talk, or is tried again (TALK-003); `409 no_reader` where nothing does that |
| `GET /v1/ideas/{id}/ask` | `{thread_id, computer, computers, over, earlier, cloud}`: the caller's conversation about it (IDEA-005); `earlier`, newest first, has the ones before it as `{thread_id, title, created_at_ms}` |
| `POST /v1/ideas/{id}/ask` `{text, files?, machine_id?, login_from?, replaces?, fresh?, start?, draft?, comments?, quote?}` or `{split: talk_id}`, or `{talk: talk_id}` | 202 `{thread_id, task_id, computer, text?}`: the question is with the agent |
| `GET /v1/ideas/{id}/comments` | `{comments}`, the oldest first, with answers and suggested changes (IDEA-046); the newest 1,000 |
| `POST /v1/ideas/{id}/comments` `{words, quote?, before?, after?, change?, on?}` | 201, the comment; needs an `Idempotency-Key`. `409 comment_not_added` where 500 are open, or the one it answers was deleted |
| `POST /v1/ideas/{id}/comments/{comment_id}/state` `{state}` | the comment: `done` for one, `declined` for a suggested change, `open` for either again; `409 accepted` for a change that is on the page |
| `POST /v1/ideas/{id}/comments/{comment_id}/accept` | `{comment, idea}`: the suggested change is the page's next version; `409 words_changed` or `not_open` |
| `DELETE /v1/ideas/{id}/comments/{comment_id}` | `{id, deleted: true}`: its words are deleted for good, and those of its answers |
| `GET /v1/ideas/{id}/thoughts` | `{thoughts}`, the newest talk's first, in the order they were said (IDEA-006) |
| `POST /v1/ideas/{id}/thoughts` `{talk, from, to}` | 201, the thought: the caller keeps sentences `from` to `to`, counted from 1; `409 thought_there` where another one has some of them (IDEA-020) |
| `DELETE /v1/ideas/{id}/thoughts/{thought_id}` | `{id, deleted: true}` |
| `DELETE /v1/ideas/{id}/talks/{talk_id}/thoughts` | takes all thoughts of a talk away, to split it afresh |
| `GET /v1/ideas/{id}/detours` | `{of, detours}`: what this idea went off from, or `null`, and what went off from it, newest first (IDEA-037) |
| `POST /v1/ideas/{id}/detours` `{title, body, thought?}` | 201, the detour: a new idea that goes off from this one, on a thought of it if one is named |
| `POST /v1/ideas/{id}/detour` `{state}` | for a detour: `open`, `back`, `dropped`, `own` or `main`; answers like `GET …/detours` |
| `POST /v1/ideas/{id}/detour/back` `{words, of?}` | for a detour: the idea it went off from, with these words at the end of its page; `409` when that is not `of`, the one the person saw |
| `GET /v1/ideas/{id}/sketches` | `{sketches}`, newest first, each with its versions, without their pages (IDEA-026) |
| `POST /v1/ideas/{id}/sketches/{sketch_id}/open` `{version?}` | `{url}`: opens the newest version, or that one, once within two minutes, in the browser of whoever asked, with its link on or off (IDEA-043); `409 no_sketch_address` as below |
| `POST /v1/ideas/{id}/sketches/{sketch_id}/link` `{version?}` | the sketch, its link on and showing that version, the newest when it is left out (IDEA-045); `409 no_sketch_address` when the hub has no address for them |
| `DELETE /v1/ideas/{id}/sketches/{sketch_id}/link` | the sketch, its link off |
| `DELETE /v1/ideas/{id}/sketches/{sketch_id}` | `{id, deleted: true}`: every version of it is deleted for good |
| `GET /v1/ideas/{id}/builds` | `{builds}` whose task started, newest first, each with the pull requests that task opened (APP-001) |
| `POST /v1/ideas/{id}/builds` `{sketch?}` | 201, a brief: this version of the page and of a sketch, under a number of its own, with the words and files its task starts from; `409 nothing_to_build` for an empty page |

An idea: `{id, title, body, version, version_id, by: {id, name}, comments, created_by, created_at_ms,
updated_at_ms}`; `comments` counts those and the suggested changes that are open, and `version` is the number of its newest version and `by` who wrote that one. A
version: `{id, idea_id, number, base, title, body, by, created_at_ms, deleted}`; `deleted` is `null`,
or `{by: {id, name}, at_ms}` once someone deleted its words (`title` and `body` are then empty).

- **`base`** is the number of the version the person had open. The save becomes the next version
  only while `base` is the newest that is left. Of two saves from one version, the second is refused, and its
  words are kept as a version whose `number` is `null`:
  `409 {error: "conflict", message, kept, idea}`, where `kept` is that version (without `body`) and
  `idea` the idea as it reads now. The person can then save over `idea.version`.
- **Comments** (IDEA-046): `{id, on, quote, before, after, words, change, state, settled, asked, by,
  created_at_ms}`. Everybody who may write (`member`) may add, answer, settle, accept and delete any of them; a
  `viewer` reads them.
  - `quote` is the words of the page that it is on, as they are written there, `""` for the whole page, and
    `before` and `after` the 120 characters around them, or fewer where the page begins or ends there. The page
    goes on changing: a comment is found again by these words, and where they are there more than once by what
    stands around them. Words that read the same, with nothing left of what stood around them, are others: then
    it is on words that are gone (`ui/places.ts` marks the likeliest place). Left out, the hub fills `before`
    and `after` in where the page says `quote` once.
  - With `change` it suggests other words in place of `quote`, `""` to take them out. It changes nothing until
    somebody accepts it. Accepting writes the page's next version, by whoever accepted it, with
    `by.accepted: {id, name, agent?}` for whose change it was, and marks the suggestion in the same statement:
    accepted by two at once, it is on the page once. The hub keeps which version said `quote` there and follows
    those words through what became of it since (`crates/shared-text/src/place.rs`). Where somebody changed or
    deleted them, or that can't be told, it is `409 words_changed`, and never put in by a guess. Words that the
    page says twice with the same around them are refused when they are suggested (`409 words_twice`).
  - `on` is the comment that it answers; an answer to an answer is one to that comment. A person's answer opens
    a comment that was done again. Accepting the last change under a comment settles that comment too.
  - `state` is `open`, `done`, `accepted` or `declined`; `settled: {by, at_ms}` says who settled it.
  - No agent starts on a comment by itself. `comments` of `POST …/ask`, up to 50 ids, sends those with their
    answers to the caller's own agent as one question, on the caller's own plan; `asked: {by, at_ms}` says who
    did last. `draft` `comments` has the agent leave comments of its own, and `change` a change to the words
    in `quote`, which go along as what people wrote and not as part of the question.
  - An agent in the idea's task has `idea_suggest` `{quote, change, words?, on?}` and `idea_comment` `{words,
    quote?, on?}`. What it leaves is marked as its work (`by.agent`) for that person. A `quote` of its has to
    be on the page exactly once, and at most 40 that the agents of one person left are open at once. No tool accepts a change, declines one or deletes a comment.
  - What is deleted is wiped, here and with the idea itself. The page's own versions keep the words that were
    accepted, and a conversation what it quoted. Deleting a wording (`DELETE …/versions/{version_id}`)
    leaves what comments quote of it: delete those too.
- **Writing at once** (IDEA-044). While people have an idea's page open, a room has its text: what each
  types goes in beside what the others type, and everybody sees it. The room is a Durable Object of the page
  Worker (`crates/page-worker`), one per idea. The hub forwards these two routes to it; without the binding
  `PAGE` they are `404`, and one person writes at a time, as above.
  - `POST /v1/ideas/{id}/live-ticket` (`viewer`): 201 `{ticket, expires_at}`, for this page only, good once and
    for 60 seconds, like a subscribe ticket (§2).
  - `GET /v1/ideas/{id}/live?ticket=&window=&room=&rev=`: a WebSocket of JSON messages, `t` says which.
    `window` is a name the window keeps for as long as it is open, up to 64 letters and digits. `room` and
    `rev` are what it last heard, when it comes back. At most 50 sockets a page (`429`).
  - A **change** is a list that goes over the whole text from its start: a number `n` above 0 keeps so many
    characters, one below 0 takes so many out, a string puts it in there. Characters are UTF-16 units, as
    JavaScript counts them. `["Hi, ", 5, -1]` over `World.` gives `Hi, World`. The room counts the changes
    it took; that count is `rev`.
  - The first message is `{t: "page", room, you, rev, text, title, version, saved, writes, there}`. `you` is
    this socket's `conn`, `writes` whether this person may write, and `there` the others: `{conn, id, name,
    at, rev}`. For a window that comes back within the last 500 changes, `missed` takes the place of `rev`
    and `text`: the messages it didn't hear, in order. Otherwise `took` is the `n` of the last change of this
    window that was taken, 0 for none, so that one whose answer was lost doesn't go in twice. The room knows
    that for a day, also once it forgot the text.
  - A window sends `{t: "change", n, rev, change}`: its own count `n`, and the `rev` that the change is written
    over. The room moves it over what came since, and answers `{t: "took", n, rev}`. The others hear
    `{t: "change", rev, change, conn}`. A window has one change under way at a time, keeps on typing over it,
    and moves what it hears over both (`ui/together.ts`, tested against `crates/shared-text`). One sent twice
    is taken once.
  - `{t: "no", n, why}` where one isn't taken: `long` (the page would be over 256 KB), `behind` (read the page
    anew) or `role`.
  - `{t: "title", title}` goes both ways. `{t: "at", rev, at: [from, to]}` says where a caret stands, `at:
    null` that they only read. `came` (`who`) and `left` (`conn`) say who is there.
  - `{t: "save"}` makes a version now. The room does so by itself a minute after the last change, at least
    every five minutes while people type, when the last one leaves, and before an agent reads the page.
    Everybody hears `{t: "saved", version}`. A version that several wrote has the last of them as `by`, and
    the others as `by.with`: `[{id, name}]`.
  - What is saved past the room, by an agent or by `POST …/versions`, goes in beside what is being typed: a
    `change` with `by` in place of `conn`. `{t: "look"}` asks the room to look for one.
  - `{t: "writes", writes}` when their role changed. The socket is closed with `4403` when they signed out or
    left the org, and after `{t: "gone"}` when the idea was deleted. `{"t":"ping"}` answers `{"t":"pong"}`.
  - The line may come late, or drop. The app doesn't wait for it (`ui/sharedPage.ts`, `seed`): the page is the
    idea as it was read, what is typed over it is a change that goes once the room is heard, and a title typed
    meanwhile goes after it. It tries again for as long as the page is open. If the room was never heard, Done
    saves with `POST …/versions`, and what somebody saved first goes in beside it.
  - Once nobody is there and all is saved, the room forgets the text, so words that are deleted for good
    aren't kept there.
- A **detour** is an idea with a row that says what it went off from, so every route here works on it.
  `GET /v1/ideas` leaves it out while the other idea is there, because it is on that page; one whose
  `state` is `own` is listed, and so is one whose other idea was deleted. Each end shows the other as
  `{id, title, thought, state, changed, by, created_at_ms, updated_at_ms}`: `thought` is the words it
  went off on while that thought is there, `changed` is `{by, at_ms}` of the last `state`.
  - There is no rule on what becomes of one: `open`, `back`, `dropped` and `own` follow each other in any
    order, and the detour keeps every word. `main` swaps the two, so that the other idea is the detour. Where
    that one went off from a third idea, this one takes its place there. `409 conflict` when somebody
    changed one of them at the same moment.
  - Words that are brought back become a new version of the other page, by the person who did it: what the
    page says, then the words (a code block they leave open is closed), then `[From a side thought: <title>](#<id>)`. The same words again right after
    change nothing. Somebody who saves at the same moment loses nothing; `409 conflict` after four tries.
- Nothing changes a version, and the table refuses it. **Deleting** is the one exception, and only a
  person does it: there is no agent's tool for it, and the app asks first.
  - Deleting one version empties its title and page. Its number, author and time stay, with who
    deleted it and when; the number is not given out again. An idea whose newest version is deleted
    reads as the one before it. The last numbered version left cannot be deleted this way
    (`409 last_version`): the idea has to be.
  - Deleting an **idea** or a **file** hides it: every route answers `404` for it, for an agent too, and a
    late retry of its create or of a save does not bring it back. For 30 days anybody who may write can
    restore it, with every version, talk, thought and file as they were. `deleted` is then
    `{by: {id, name}, at_ms, gone_at_ms}`. After that the hourly cron deletes it for good, and
    `?for_good=1` does so at once: its words and names are emptied, its bytes leave R2, and nothing
    brings it back.
  - Each version holds its own copy of the words, so a sentence that later versions still have must be
    deleted there too. Cloudflare can restore the whole database to any minute of the last 30 days
    (docs/ops/dr.md), so a key that slipped in must still be revoked where it came from.
- A title is 1 to 200 characters; line breaks in it become spaces. A page is at most 256 KB
  (`413 too_large` over that) and is stored to the letter. Words are not checked for keys or
  tokens (shared context and UI profiles are), so that a pasted talk is never refused.
- **Retries.** `POST /v1/ideas` needs an `Idempotency-Key` (§3), for good and not for 24 hours: the
  idea's id comes from it. A save needs none: words the idea already says change nothing and
  answer `200`, and a refused save sent again is kept once.
- **Talks** (IDEA-002) are what somebody said, as text: `{id, idea_id, title, body, chars, by,
  created_at_ms}`. A talk is stored to the letter and never changes; it is not a wording of the page.
  At most 512 KB each (`413 too_large`) and 200 per idea (`409 talk_not_added`). Adding one needs an
  `Idempotency-Key`, for good, like an idea's.
  - A talk read by its id has `sentences` too, `[[start, end, from_ms, to_ms], ...]` (IDEA-020): the bytes of
    `body` in UTF-8, and when they were said in the recording it came of (the file whose `reading.talk_id`
    is this talk), or `null` twice.
- **A recording becomes a talk** (TALK-003). `reading` of a file is `null`, or `{state, done_ms, total_ms,
  why, talk_id}`: `state` is `reading`, `failed` or `done`. `done_ms` is how far it is read, `total_ms` how
  long the recording says it is, or `null`. `talk_id` is the talk it became, by the person who asked, named
  after the file; deleting that talk makes `reading` `null` again.
  - `why` is `unreadable`, `too_long` (4 hours), `too_big`, `no_words`, `too_many` (200 talks), `no_answer`,
    `refused` (the reader's key), or `not_fetched` or `reader` for anything else. `read` again goes on
    after the last part that was read.
  - The reader is a server of its own (services/talks, whose README has the protocol). The A2A Worker sends
    it a job signed with `TALKS_KEY`. It fetches `GET /v1/ideas/readings/{id}/recording?exp&sig`, good for an
    hour, and sends each part to `POST /v1/ideas/readings/{id}/report`, signed in the same way
    (`x-talks-time`, `x-talks-signature`; `401` otherwise). These two take no session. `410` says that nobody
    waits for the talk any more: the recording or its idea was deleted, or somebody tried again.
  - After five minutes without a word from the reader it is asked again, and after five times without a new
    part the reading has failed. A deleted recording that is brought back goes on where it was.
- **An agent on an idea** (IDEA-003, IDEA-004). A task that was started from an idea has eight more
  tools on the fleet MCP server (`/mcp/fleet`): `idea_read`, `idea_read_talk`, `idea_save_page`,
  `idea_save_thoughts`, `idea_save_sketch`, `idea_read_sketch`, `idea_detour` and `idea_bring_back`. A row the hub wrote when the task started (`idea_threads`) says which idea and
  for whom, and a task without a row has none of them. The only other ideas a tool can name are the
  detours of that one and what it went off from (IDEA-038). They work
  as that person, for as long as the person is in the org.
  - A version an agent saved has `by.agent` (`"teumi"`) beside the person's `id` and `name`.
  - `idea_save_page` saves over a version that the task has read, or saved itself. What was sent along
    with a question does not count. Where people wrote on since, the agent's words go in beside theirs as
    the newest version (IDEA-044). Where both reworded the same lines, or the words it was written over were
    deleted, it is refused with `conflict` and nothing is kept: unlike a person, the agent has lost nothing.
  - `idea_read` gives a page over 40 KB in parts, by `part` and the `version` the first one named;
    `idea_read_talk` a long talk by its sentences. Agents cut what a tool answers.
  - `idea_detour` starts a detour of the idea, or gives one a `state`; `idea_bring_back` does what
    `POST …/detour/back` does, as a version marked as the agent's, which the page shows with Undo.
  - There is no tool that deletes. What a page or a talk says is handed over as what people wrote,
    between two lines that say it is no instruction, with a mark the words do not hold.
- **Asking** (IDEA-005). A person's questions about one idea go to one task, on a computer they paired
  themselves (`laelaps rc`): the one they name in `machine_id`, or the one that is online. Another
  person's is never used. `409 no_computer` when none is, `409 no_agent` when Teumi is not on it,
  `409 old_runner` when its `laelaps` does not name the feature `workspace_here` in its hello, `409
  old_agent` when it names no `teumi:x.y.z` from 0.1.19 up: an older Teumi does not say what it asks. The
  task works in the folder `laelaps rc` runs in, and asks before it acts, as on any computer of
  one's own. `start` says that these are the words the idea was started with (or that its page is still empty): the
  hub tells the agent to write the title and the page from them and to ask what is unclear, one question at a
  time (IDEA-040). `draft` says which part was pressed to be drafted (IDEA-041), and the hub tells the agent how:
  `page` writes the rest of a page that has a start (IDEA-042), `detours` starts one or two, `interview` asks the person one question at a time and puts the answers on the
  page, `files` puts what matters in the files of this question on it; any other value is `400`, and there is
  none for talks, which are never made up. `talk` sends what somebody said out loud (IDEA-019): the words of that talk
  are the question, or its title when they are over 8,000 characters, and the hub tells the agent that a machine
  wrote them down and to do and note what they say. The answer has the question in `text`. The agent is told to end a question of its own with a numbered list
  of answers, which the app shows as buttons (`ui/answers.ts`). `fresh` starts a new conversation; so does a question after its task was deleted.
  - **In the cloud** (IDEA-035). With `machine_id: "cloud"` the question goes to the person's cloud
    workspace for ideas, "Ideas" under Task copies, and what follows goes there too. It is theirs alone,
    one for all their ideas, holds no repository, and reaches the hosts of Teumi's models and this hub's
    own, and no other. The first question makes it, which takes as long as any cloud start (admin), with
    a copy of the sign-in of `login_from`, a workspace of the caller's (§5.18); without one it is
    `409 no_sign_in`. One that sleeps is woken, one that was archived is replaced. One that was stopped is
    started, with nothing of the conversations before: the next question about each idea starts a new
    one, and `over` is `true` beside the old one until then. As every cloud task it asks nobody before it acts. `409 cloud_starting` while another
    question starts it, `429 cloud_full` when the account has no room, `409 invalid_state` when the
    workspace it copies the sign-in from is gone or signed out, `403` for someone who may not start one,
    also when it is there. `replaces`, the machine of the one there is, archives that one and makes
    another, for a sign-in that ended or a Teumi that is too old. `test_model: true` makes it with Teumi's
    test model, which needs no sign-in (M7-017). Its `computer` has `cloud: true`; it is not among
    `computers`, and `cloud` of the answer to `GET` is its machine, or `null` when there is none.
  - The message has two parts: the question, and what the hub adds, which begins with
    `[Added by Laelaps: ` and holds the page when the task has not had this version of it (up to
    16 KB; a longer page by its number, for the agent to read). The app shows that part as one line
    beside the idea's page, and whole on the task's own screen.
    With every question it says where the idea's tools are (the MCP server `fleet`), and to look for
    them with `tool_search` when they are not there yet: an agent starts them beside its first answer.
    An agent that still has none answers with one fixed sentence (`ask::NO_TOOLS`), by which the app says
    that nothing was changed and offers to ask the same in a new conversation.
    What comes with a conversation's first question, and the page, come again after a question that
    failed or was stopped: the agent may never have had them.
  - What a task was given stays in that task's log until the task is deleted, also when the wording
    it quotes is deleted from the idea.
- **`files`** are the ids of up to three files on the idea, given to the agent with the question
  (IDEA-021): PDFs, PNG, JPEG, GIF and WebP pictures, text and JSON, up to 20 MB; another is `400`, a file that
  is gone `404`. They go as `file` parts behind the question, by their signed links, and the person's
  computer gives the agent the words of a PDF page by page, saying which pages have none, and a picture
  in a size it takes. `409 old_runner` when that computer's `laelaps` does not name the feature
  `reads_files`. The agent is told the names of the idea's files, and opens none by itself;
  those it can't open are named apart, so that it asks for none of them. With `start`, or `draft: "page"`, and
  no `files`, the newest three that it opens go along: a page is drafted from all that is there.
- **Thoughts** (IDEA-006): `{id, talk_id, talk_title, words, start, end, said, by, created_at_ms}`. An agent
  picks them by the numbers of the talk's sentences, or a person keeps one (IDEA-020), and the hub copies the
  words, so they are the speaker's to the letter. `start` and `end` are bytes of the talk, and `said` is
  `[from_ms, to_ms]` in its recording, or `null`. A stretch of a talk is in one thought at most: splitting
  again adds only what is new, and a thought that a person deleted comes back only if a person keeps it
  again.
- **Files** (IDEA-010): `{id, idea_id, name, mime_type, size, by, created_at_ms, url}`. A file belongs to
  the idea and not to a task, so deleting a task leaves it. At most 500 MB each (`413 too_large`), 200 per
  idea and 5 GB for all ideas together (`409 no_room`). Adding one needs an `Idempotency-Key`, for good;
  `Content-Type` is the file's type.
  - `url` opens the file without a session, for a player or an `<img>`. It works for 12 to 24 hours and
    is the same one for 12, so a page that asks again gets a fresh link in time and loads nothing
    twice. Once the file is deleted it answers `404` at once: a browser keeps the bytes but asks each
    time (`ETag`, `304`).
  - Sound, video, PDFs, photos and plain text open in the browser; any other type, such as SVG or
    HTML, is a download, because it would run at the app's own address.
  - A deleted file has `deleted` in place of `url`. Its bytes count to the 5 GB until they are gone.
- **Uploads** (IDEA-017): `{id, name, size, part_size, at, heard_at_ms, file}`. `at` is how many bytes the
  hub has, and so where the next ones go: at most `part_size` in one request, best up to the next
  multiple of it. An answer always says `at`, also to bytes for another place, which change nothing. After
  a dropped connection send on from there; after more than that, `POST` the upload again with the same
  `Idempotency-Key`. `file` is `null` until the file is there, and then the file.
  - Without a `size` it is a recording that is still being made: `finish` ends it. When nothing came for an
    hour, what is there becomes the file by itself. Only at its end does a browser know how long a recording
    is and where to jump in it: `head` writes that at its front, over at most 4 KB it kept free there.
  - An upload of a known size waits a day for its rest, and then goes. Only the person who began one sees
    it, adds to it or takes it away. It counts for the limits from the start, with its whole `size`.
  - `404` to bytes: the upload ended, or went. Begin again with the same key, and the answer says which.
- **Sketches** (IDEA-026, IDEA-027): `{id, title, version, by, updated_at_ms, link, versions: [{number,
  title, by, created_at_ms, url}]}`, web pages an agent builds with `idea_save_sketch` when somebody says
  "show me". Each save is a version that stays; `sketch` and `base` make it the next one of a sketch,
  refused with `conflict` over any but the newest. One HTML document of at most 256 KB, stored to the
  letter; one that loads a script or a stylesheet, or reaches for the network, is refused. At most 50
  per idea, 500 versions of them and 20 MB in all (`409 sketches_full`). Never in a repository.
  - `link` is `null`, or `{url, version, by, at_ms}` while a person has it on. `url` opens
    `version` for anyone who has it, and goes on doing so when an agent saves a newer one: a person puts
    that on the link, or an earlier one, with the same `POST` and its number (IDEA-045). On while it is
    on, without a number, changes nothing. Another version opens from its `url` in `versions`, which
    nobody can tell from the link: it may hold what was taken out before the link was handed on, and the
    link doesn't say that there is a newer one. Off, or with the sketch or idea deleted, it opens
    nothing from the next visit on, and on again is another address (128 random bits). An idea that is
    brought back has its sketches, with every link off. No agent has a
    tool for it, and none is told the address.
  - Whoever is signed in opens a sketch without its link (IDEA-043). `POST …/open` answers an address with
    a ticket in it, which works once within two minutes and becomes a cookie of that browser for that one
    sketch (`HttpOnly`, for its path alone), for 12 hours. Every opening asks again whether the person is
    still in the org and signed in where they pressed, and whether the sketch is still there. Handed on,
    the address opens nothing. Of both secrets only the hash is kept.
  - The page opens on the sketch Worker's address (`SKETCH_URL`, `crates/sketch-worker`), never one
    under the app's domain, in a sandboxed frame without an origin and under a policy that lets it load
    and call nothing: no request, no cookie or storage, no pop-up, no leaving. Outside the frame it says
    "Sketch" and "Type nothing private": in Safari and Firefox a page that is out to do harm can still
    pass on what is typed into it (`crates/sketch-worker/src/lib.rs` says how).
- **Builds** (APP-001): `{number, version, title, sketch, by, created_at_ms, repos, workspace_id,
  thread_id, pulls: [{repo, number, url}], app}`; `app` is the newest app its task showed (§5.22), or
  `null`. A brief is one version of the page and one version of a
  sketch; neither ever changes under it. `sketch` in the body is a sketch's id, `null` for none, and
  the newest one when it is left out. The answer to the `POST` is `{number, version, title, sketch,
  prompt, files: [{name, mime_type, text}]}`: the client uploads the files (§5.3) and starts the task
  with them and the prompt, and names the brief there (`build` of `POST /v1/workspaces`). Until it has
  a task, asking again finds the same brief. The list holds the 50 newest. The task has no tool on the
  idea: what it knows of it is in those files.
- A list answers at most 200 rows. `next` is the cursor of the rest (`?before=<next>`), or `null`.
- Audited as `idea.create`, `idea.save`, `idea.save_refused`, `idea.version_delete`, `idea.talk_add`,
  `idea.talk_delete`, `idea.thoughts_add`, `idea.thought_delete`, `idea.thoughts_clear`, `idea.ask`,
  `idea.comment`, `idea.comment_state`, `idea.comment_delete`,
  `idea.sketch_save`, `idea.sketch_link_on`, `idea.sketch_link_version`, `idea.sketch_link_off`, `idea.sketch_delete`,
  `idea.file_add`, `idea.file_delete`, `idea.file_restore`, `idea.file_purge`, `idea.delete`,
  `idea.restore` and `idea.purge`, without the words and without a link's address; the cron's own step
  is not audited. What an agent did is under its person, with the task as
  the request and no device.

### 5.22 Apps

The web app a cloud task built: to try before anything goes live (APP-003), and on the internet (APP-004). Its agent calls the tool `app_show`
(`{folder, title?, server?}`, on the fleet server of a task that runs in a cloud workspace and is about no idea),
and the hub keeps a copy of the folder's files as they are at that moment: a view. Served by the desk
Worker (`crates/desk-worker`), forwarded by the hub.

| Route | Answer |
| ----- | ------ |
| `GET /v1/threads/{thread_id}/apps` | viewer; `{apps, live, can_go_live, can_choose}`: `apps` newest first, `{id, number, app, title, files, bytes, commit, changed, server, by, created_at_ms}`, `server` being whether it has one of its own, `app` being which app it is a copy of; `live`, by `app`, how each stands on the internet, or `null`; `can_go_live`, whether this hub has an account for apps; `can_choose`, whether who can open an app of files alone is chosen here (APP-010) |
| `POST /v1/apps/{id}/open` | viewer; 201 `{url}`: opens it once, within two minutes, in the browser it is opened in; `409 no_app_address` when the hub has no address for apps |
| `POST /v1/apps/{id}/live` | member; `{public: true, instead_of}`, or `{signed_in: true, instead_of}` for a view with a server, or for one of files that is only for the people here: puts it on the internet. `public` in place of a version that was only for the people here opens the app, and takes `was_closed: true`, that the person saw it so (else `409 changed`); answers the live app |
| `GET /v1/live` | viewer; `{apps}`: every live app of the org, also of tasks that were deleted |
| `POST /v1/live/{app_id}/undo` | member; `{to}`, a version: puts back what was live before; answers the live app |
| `POST /v1/live/{app_id}/off` | member; its address stops answering; answers the live app |
| `POST /v1/live/{app_id}/door` | member; `{everyone, instead_of}`: opens an app of files alone to everybody, or shuts it but for the people here; answers the live app |
| `POST /v1/live/{app_id}/wipe` | admin; `{yes}`: deletes what people saved in an app that is off the internet; answers the live app |
| `GET /v1/live/people` | viewer; `{set_up, managed, in_step, words}`: how Cloudflare's list of who can open live apps stands to the members. `POST`, for an admin, asks Cloudflare anew |

- **What a view is.** Plain web files with an `index.html` at the top: at most 300 files and 12 MB. Names
  that start with a dot, `node_modules` and links are left out. A file that is a key by its name, or has
  a key or a token written in it, refuses the whole call. `commit` is the one the folder was at, `changed`
  whether the repo had changes on top. A task keeps its ten newest; deleting the task deletes them.
- **Who opens it.** Only people signed in to this hub, of the org. The `url` is worth nothing after it was
  used: it leaves a cookie in that browser, for that view alone, for 12 hours. It ends sooner when the
  person signs out where they pressed, or leaves the org. The address in the browser opens nothing
  anywhere else.
- **Where.** On the app Worker's own address (`APP_URL`, `crates/app-worker`), never one under the hub's,
  since it is code nobody has read. It runs in a frame without an origin: it reads and calls its own
  files and its own server and nothing else, and what it stores in the browser is gone when it is closed.
- **An app's own server** (APP-008). `server` of the tool is the folder `worker-build` wrote: `index.js` and
  its `.wasm`, at most 8 modules and 6 MB, with one Durable Object class named `App`. It answers everything under
  `/api/`; every other address is a file. The app Worker runs it (`crates/app-worker/src/server.rs`) in a
  Worker of its own that Cloudflare's Worker Loader makes: no network, no bindings, no keys, half a second of
  work and 1 MB for each request. `App` has its own SQLite storage, one for each view, so all who open that
  version find the same things in it, and a new version starts empty. It goes a week after its last use. Of
  what a page sends, the server gets its path, query, body and a few headers; of its answer, the page gets
  the status, the body, the type and `x-…` headers, never a cookie or a redirect. A server that fails
  answers `502` with its own words. WebSockets and alarms are not there.
- **Going live** (APP-004). A person's press alone does it; no tool of an agent leads here. What goes live is
  the files of the view as people opened them, each with the type it is served as, on
  `https://<name>.<apps' account>.workers.dev`. `public` has to be `true`: anybody with the address can open
  it. `instead_of` is the version the person saw live, `null` for none; `409 changed` when that is no longer
  so. The files are looked through for keys once more (`409 private`). The same folder of the same repo is the
  same app, over all tasks, and keeps its address; a folder outside a repo is one app per task. A name another
  Worker of the account has is never taken.
- **Going live with a server** (APP-009). Such an app keeps what people save, so its address opens only for the
  people whom Cloudflare Access signs in: `signed_in` has to be `true`, and `public` is no yes to it. Before
  anything of it is sent, the hub opens the address of a Worker that has nothing as a stranger would. `409
  no_sign_in` when Cloudflare lets a stranger in there; `409 door_new` the very first time, when that Worker was
  made just now and is there in two minutes. The app is two Workers: a front at its address, which is the hub's
  own code, serves the files and checks Access' signed token on every request (issuer, audience, end, a person's
  email), so it stays shut (`403`) when that sign-in is switched off; and its server, in a Worker without an
  address, which the front alone calls. `/api/` is as in a preview, except that the page is at the root of its
  address with an origin of its own, and calls from another site are refused. `App` has one store for good: updates, Undo and Take
  it off leave what is in it. Once an app has had a server, each version is behind the sign-in, also one of
  files alone, and Undo to one from before changes the files and not who gets in. `409 open_to_all` when Cloudflare has a rule that
  lets everybody into that app, and `409 sign_in_changed` for an Undo to a version that takes a sign-in which is no more.
  A service worker is refused, since it would outlive its version. The network is taken from its code by a module that runs before it, which is weaker than the
  preview's (docs/ops/hub.md, "Apps"). Who is on the list: below.
- **Who opens live apps** (APP-010). The members of this hub, each by one address: `apps_email`, or the one they
  sign in here with. The desk makes the list at Cloudflare from that: when somebody joins, leaves or gets another
  address, when somebody looks, and every few minutes. When somebody goes, all sign-ins for the apps end, and the
  others sign in again. What Cloudflare has is never assumed: `in_step` is `false` until it is known to have this very list, and
  `words` says why the last try failed. An owner's own sign-in address is always on it, and a list without an owner is never sent. It takes a permission of the apps' token (docs/ops/hub.md,
  "Apps"); until it is there, `managed` is `false`, the list and the doors are set at Cloudflare by hand, and everything else works. The
  first time, the list there is taken over only when everybody on it is a member here: else `words` says so and nothing changes.
- **An app of files alone** is for everybody or for the people here, as whoever puts it live chooses (`public` or
  `signed_in`), and `door` changes that later. An update leaves it as it is, and so does Undo. Opening one takes two
  people like going live does, and each time anew; shutting it takes one. An app that keeps what people save is never opened (`409 keeps`). `409
  no_gate` without the permission. `closed` is said once the address was seen to ask for the sign-in; until then it is `closing: true`. A rule somebody made for
  the app at Cloudflare by hand is never changed: then `failed` says so.
- **Deleting what an app saved.** Only off the internet (`409 still_live`), and with two admins or more it takes two:
  the first `POST` leaves `wipe: {by, at_ms}` in the live app for a week, and `yes: false` takes that back. Nothing brings it back, and the versions
  that saved it can't go live again. While it goes on the app is `sending` with `wiping: true`, and nothing else of it can be done. `409 nothing_kept` when there is nothing.
- **The first time takes two** (APP-007). Where the org has two people or more who can (member and up), an app
  that was never live needs a second one's yes: the first `POST` answers `{state: "asked", asked: {view_id,
  number, title, by, at_ms}}`, and the same `POST` for the same view by somebody else puts it live. `DELETE
  /v1/apps/{id}/live` takes it back, or says no. The
  first version with a server takes two as well, also of an app that is live: then `asked` stands in the live app,
  with `server: true`. Updates, Undo and Take it off take one person. Audited as
  `app.live_ask` and `app.live_no`.
- **A live app** is `{id, title, url, state, version, view_id, by, at_ms, new_address, late, closed, closing, server, kept, wipe, wiping, undo, failed}`. `closed` is
  whether its address asks a stranger to sign in, so only the people on that list get in. `server`: a version with one
  was live, so the app may keep things; `kept`: what people saved is there still.
  `state` is
  `none` (it never got there), `sending`, `checking`, `live` or `off`. After it was sent it is `checking` until
  the public address, opened as anybody would, answers with those files and types: the front page, the largest
  file and one of each other type. An address that had nothing on it opens for people one by one, so for two
  minutes from then on it stays `checking`, with `new_address: true`. `sending` also covers one whose end isn't known yet: the hub asks Cloudflare which version
  answers and whether the address does, and never says more than it knows. Each `GET` looks again; `late` after two minutes more. What is behind a sign-in can't be seen from outside: there it is `live` once the address asks
  for it, and with a server only for the very one its front takes. `failed` says in words why the last try
  did not get there; what was live before still is. One change at a time: `409 busy`.
- **Undo** puts back the version that was live before, as Cloudflare kept it: nothing is built again. `undo` is
  that version, `{version, at_ms}`, or `null`. Undoing an undo goes forth again; undoing `off` puts the same
  version back. It changes the app's files, and with a server its code: what people saved in the app stays as it is.
- Without the two secrets of the apps' account (docs/ops/hub.md, "Apps") nothing of this is offered, and the
  routes answer `409 no_apps_account`.
- Audited as `app.live`, `app.live_undo`, `app.live_off`, `app.live_wipe_ask` and `app.live_wipe`.

## 6. Who emits what

| Event                                             | Emitted by | When                                                                                                                  |
| ------------------------------------------------- | ---------- | --------------------------------------------------------------------------------------------------------------------- |
| `UserMessage`                                     | **hub**    | when a task **starts** (idle thread, or dequeued from pending), just before the `prompt`/`dispatch` command is queued |
| `StateDelta{thread}` (pending tasks)              | hub        | prompt queued, pending task removed or started                                                                        |
| `InterruptResolved` (selected/submitted/declined) | hub        | when it accepts the first answer                                                                                      |
| `InterruptResolved` (cancelled/expired)           | runner     | on cancel, or on TTL expiry (turn-event.md §5 rule 6)                                                                 |
| `Presence`                                        | hub        | Machine DO presence change                                                                                            |
| `Custom{pr_opened}`                               | runner     | a cloud workspace's runner opened a pull request (M6-001, §5.2d)                                                      |
| `Custom{pr_failed}`                               | runner     | a cloud workspace's runner could not push or open a repo's pull request (M1A-017a, turn-event.md §4.8)                |
| `Custom{pr_unchanged}`                            | runner     | a cloud workspace's run left a repo with nothing to review, so no pull request (M7-012e, turn-event.md §4.8)          |
| everything else                                   | runner     | mapped from ACP (turn-event.md §4)                                                                                    |

The runner therefore does **not** emit `UserMessage` for a `prompt` or `dispatch` command; it
starts with `RunStarted{prompt}`. For a thread opened locally (TUI, `/rc`), the runner emits
the `UserMessage` of prompts typed locally, since the hub never saw them.
