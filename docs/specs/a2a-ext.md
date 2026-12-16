# A2A extension: TurnEvents over A2A (v1)

Extension URI: `https://github.com/howlerops/sprite-machine/a2a/ext/turn-event/v1`

How the hub's A2A edge (`/a2a/agents/{id}`, [client-api.md §5.15](client-api.md)) carries a
task's TurnEvents ([turn-event.md](turn-event.md)) over A2A 1.0 streams, and how our own A2A
client reads them back (the edge in, M2-005). The mapping is
`crates/protocol/src/mapping/turn_a2a.rs` (M1A-005b); the stream is
`crates/a2a-edge/src/server/stream.rs`.

## Streams

`SendStreamingMessage` and `SubscribeToTask` answer `text/event-stream`. Each frame is one
line `data: <JSON-RPC 2.0 response>` and a blank line; the response's `id` is the request's.

1. The first frame is the task as it stands (`result.task`), with its history.
2. Then one frame per item (`result.statusUpdate` or `result.artifactUpdate`), in thread log
   order, for each later TurnEvent of the task.
3. The stream ends at a final state (`COMPLETED`, `FAILED`, `CANCELED`), or when the run
   pauses on interrupts (`INPUT_REQUIRED`, `AUTH_REQUIRED`). A task already final answers the
   first frame alone. A client that loses the stream, or wants to follow a paused task, calls
   `SubscribeToTask` again.

Every subscriber reads the same thread log, so all of them see the same items in the same
order.

## Asking for the extension (M1A-005c)

The extension is optional (A2A §3.2.6). A client that wants it lists the URI above in the
`A2A-Extensions` request header (a comma-separated list; other URIs in it are ignored). Only
then do stream frames and plain answers carry extension parts, `ext/usage` and artifact
`ext/kind` metadata, and the stream answer's own `A2A-Extensions` header names the URI. Without
it, extension parts are left out, a message left with no parts is dropped (its status update
still goes, without a message), and diffs and terminals keep their parts without the
`ext/kind` metadata. `ext/seq` stays on every update either way. Our own client (M2-005) always
asks.

## Conventions

- **`metadata["ext/seq"]`** on every status and artifact update: the TurnEvent's thread `seq`.
  It rises through a stream. A reader that reconnects drops items whose `(taskId, ext/seq)` it
  already has.
- **Extension parts.** Details A2A has no field for travel in a `DataPart` whose
  `metadata["ext/kind"]` names them: `reasoning`, `tool`, `plan`, `policy`, `approval`, `form`,
  `auth`, `interrupt.resolved`, `session-config`, `subagent`, `flow`, `checkpoint`. The part's
  `data` is the TurnEvent's `event` object as-is (snake_case, with `type`), except `reasoning`,
  which is `{ "message_id", "text" }`. A message with such a part lists the extension URI in
  `extensions`.
- **Usage** travels as `metadata["ext/usage"]` (the `StateSnapshot`/`StateDelta` event) on a
  status update.
- **Diffs** are artifacts `<toolCallId>:<path>` (`media_type` `text/x-diff`) holding a unified diff, split into parts
  of at most 2000 lines: the first has `append: false` and `metadata` `{ "ext/kind": "tool.diff",
  "path", "tool_call_id", "new_file" }`, later ones `append: true`, the last `lastChunk: true`.
  Joining the parts in order gives the whole diff.
- **Terminals** are artifacts (`text/plain`): a snapshot replaces (`append: false`, metadata
  `ext/kind` `terminal` and the command, cwd and exit), an append adds output, and the artifact
  is `lastChunk` once it has an exit code.

## Mapping

| TurnEvent                              | A2A                                                                    |
| -------------------------------------- | ---------------------------------------------------------------------- |
| `UserMessage`                          | nothing (it is in the leading `Task`'s history)                        |
| `RunStarted`                           | status `WORKING`                                                       |
| `TextMessage{Start,Content,End}`       | at `End`, a status `WORKING` message of one `TextPart` (its message id) |
| `Reasoning*`                           | at `End`, a status `DataPart` `reasoning`                              |
| `ToolCall{Start,Args,Result,End}`      | a status `DataPart` `tool` each                                        |
| `Activity{diff}`                       | artifact `<toolCallId>:<path>` (`<activityId>` without a tool call): a unified diff (`text/x-diff`, `ext/kind` `tool.diff`) in parts of at most [`DIFF_CHUNK_LINES`] lines, with `append`/`lastChunk` |
| `Activity{plan}` / `{policy}`          | a status `DataPart` `plan` / `policy`                                  |
| `Activity{terminal}`                   | artifact `<activityId>` (`text/plain`, `ext/kind` `terminal`): snapshot replaces, append appends, `lastChunk` once it has `exit` |
| `Interrupt{approval\|form}`            | status `INPUT_REQUIRED`: the title (`TextPart`) + `DataPart` `approval` / `form` |
| `Interrupt{auth}`                      | status `AUTH_REQUIRED` + `DataPart` `auth`                             |
| `InterruptResolved`                    | a status `DataPart` `interrupt.resolved` (`WORKING` once none is open) |
| `StateSnapshot/Delta{session}`         | a status `DataPart` `session-config` (thread-scoped ones too, while the task runs) |
| `StateSnapshot/Delta{usage}`           | a status update with `metadata["ext/usage"]` = the event               |
| `Subagent{Started,Finished,Error}`     | a status `DataPart` `subagent`; the child task in `referenceTaskIds`   |
| `Step{Started,Finished}`               | a status `DataPart` `flow`                                             |
| `Checkpoint`                           | artifact `<checkpointId>`: one `DataPart` `checkpoint`, `lastChunk`    |
| `RunFinished{success}`                 | status `COMPLETED` (message: the last assistant message)               |
| `RunFinished{interrupt}`               | status `INPUT_REQUIRED` / `AUTH_REQUIRED` again; the stream ends       |
| `RunError{cancelled\|error}`           | status `CANCELED` / `FAILED` (message: the error)                      |
| `Presence`, `Raw`, other scopes        | nothing                                                                |

A message id is the TurnEvent's own where it has one, otherwise `<taskId>:<seq>` (interrupts)
or `<taskId>:status` (the error of a failed or cancelled task).

## Reading an outside agent (M2-005)

The hub also reads A2A from outside (`byo`) agents into a thread
(`protocol::mapping::a2a_turn`, `a2a_edge::client::ingest`; route in `client-api.md` §5.16).
The mapping above is read backwards: an extension part becomes its TurnEvent again, a text
part a `TextMessage`, an artifact a `TextMessage` (or a terminal `Activity`, or a `Checkpoint`).
An agent that does not use this extension still maps:

- **Dedup.** An item with `ext/seq` is taken once per seq; one without is taken once per its
  content. Messages count once per `messageId`; an artifact that ended stays ended. A leading
  `Task` (the first frame of every stream, so also after a resubscribe) adds only history and
  artifacts not seen yet, and its status only when the state changed.
- **Foreign items** (another task id) and anything after the final state are ignored.
- **Input.** An `INPUT_REQUIRED` or `AUTH_REQUIRED` without an `approval`/`form`/`auth` part
  becomes a `form` or `auth` interrupt titled by the status text, and the run pauses. When the
  agent moves on, its open interrupts are resolved by the agent and the run resumes.
- **The end.** `COMPLETED` finishes the run; `FAILED`, `REJECTED` and `CANCELED` end it with a
  `RunError`, after closing every open message, tool call and step. An agent that cannot be read
  ends the task the same way.

## Pushes from an outside agent (M2-006)

An outside agent whose card says it pushes and does not stream is asked with a push config for
the one task (`a2a_edge::client::push::config`; webhook in `client-api.md` §5.16). Its later
updates are read with the same mapping and the same dedup as a stream: the ask saves its reader
(`A2aTurn`, serialized in D1) once it has read the agent's first answer, and each push continues
from the saved reader, so a repeated push adds nothing and an item about another task is
dropped. Two pushes never save over each other (the save is guarded by the config's push
count; the loser is retried). When the task reaches a final state, or the ask fails, the config
is closed and its token stops working (`410`).

## Push notifications to a client (M1A-008)

A client of our agents can name a webhook for a task instead of holding a stream open
([client-api.md §5.15](client-api.md)). Each notification is one stream item, as a stream frame's
`result` would be, but only for status changes: a `statusUpdate` while
the task works or waits, and the whole `task` once it is final, with its artifacts and without
history. Text deltas and tool updates are not pushed one by one; a client that wants them reads
the task (`GetTask`) or subscribes (`SubscribeToTask`). Our extension's parts go only to a client
that asks for them on a request, so pushed tasks are plain A2A.

## Flows as agents (M5C-012)

A flow published as an agent ([client-api.md §5.15](client-api.md)) has no TurnEvent log of its
own: its task is projected from the flow run's state. The run's steps map as a fleet agent's turn
does (a run that starts is `WORKING`, one that ends is final), and each succeeded step with an
output adds one artifact, `step:{path}` (plus `:{iteration}` in a loop), whose one data part is the
step's output and whose metadata holds `stepId`, `iteration` and `attempt`. A stream sends each
artifact once, as an `artifactUpdate` with `lastChunk: true`, when its step finishes. Our
extension's parts go only to a client that asks for them, as above.
