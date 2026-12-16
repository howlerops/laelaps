# A2A 1.0 type source: hand-written serde types in `protocol::a2a`

Ledger item M0-004. Decided 2026-12-16.

## Decision

The A2A 1.0 wire types are **hand-written serde structs in `crates/protocol/src/a2a/`**.
They follow the protobuf JSON mapping of the official `lf.a2a.v1` package (camelCase
field names, `SCREAMING_SNAKE` enum values, `oneof` as "exactly one member present").
No A2A crate is a dependency, and no code is generated at build time.

## Why not a crate

The Rust crates on crates.io (`ra2a`, `a2a-rs`, `a2a-rust`, `a2a-types`, `a2a-lf`,
`a2a-protocol-types`, `turul-a2a-types` and others) were checked against the four 1.0
wire rules below. At the time of writing, most still model 0.3 (`kind` discriminators,
`final` on status events, slash method names, `url` on the card). The few that track
1.0 are young, single-maintainer, and pull in an HTTP or async runtime (`tokio`,
`reqwest`, `axum`, `tonic`) that `protocol` must not carry: `protocol` builds for
`wasm32-unknown-unknown` and is linked into the hub Worker.

## Why not codegen from `a2a.proto` / JSON Schema

`prost` + `pbjson` would give exact proto JSON, but adds a build step (protoc), a
generated tree that is hard to read, and `prost` types that are awkward to construct in
tests. The surface we need is small (about 40 messages), changes rarely, and is fully
covered by the wire tests in `tests/a2a_wire.rs`, so hand-written types cost less.

## The 1.0 wire rules every type must pass

`tests/a2a_wire.rs` checks these on every build:

1. **PascalCase methods.** JSON-RPC methods are `SendMessage`, `SendStreamingMessage`,
   `GetTask`, `ListTasks`, `CancelTask`, `SubscribeToTask`,
   `CreateTaskPushNotificationConfig`, `GetTaskPushNotificationConfig`,
   `ListTaskPushNotificationConfigs`, `DeleteTaskPushNotificationConfig`,
   `GetExtendedAgentCard`. The 0.3 names (`message/send`, `tasks/get`, ...) are rejected.
2. **No `final` and no `kind`.** No serialized value carries a `kind` discriminator or a
   `final` flag. Parts are one unified `Part` with exactly one of `text`, `raw`, `url`,
   `data`; stream events are told apart by member name.
3. **`supportedInterfaces`.** `AgentCard` has `supportedInterfaces[]` (each with `url`,
   `protocolBinding`, `protocolVersion`, optional `tenant`) and no top-level `url`,
   `protocolVersion`, `preferredTransport` or `additionalInterfaces`.
4. **`StreamResponse` is a oneof** of `task`, `message`, `statusUpdate`,
   `artifactUpdate`; `SendMessageResponse` is a oneof of `task`, `message`.

Enum values are the proto names: `TASK_STATE_*`, `ROLE_*`. A2A errors are JSON-RPC
errors with codes -32001 to -32009 and an `ErrorInfo` detail whose `domain` is
`a2a-protocol.org` and whose `reason` names the error (`TASK_NOT_FOUND`, ...).

## How it is wrapped

- `protocol::a2a` holds data types only: no I/O, no async, no HTTP. `AgentCard` keeps
  fields it does not model (security schemes, signatures, future additions) in a
  flattened `extra` map, so a card read from a third party round-trips unchanged.
- `protocol::a2a::rpc` holds the JSON-RPC 2.0 envelopes, the `Method` enum, the error
  codes and the `A2A-Version` header constant.
- Mapping between A2A and the internal `TurnEvent` lives in the edge crates, not here.

## Who may import it

A2A is an **edge** protocol (plan §1: "A2A only at the edges"). Only
`crates/a2a-edge` and `crates/hub/src/a2a` import `protocol::a2a`. The runner, the
sidecar, client-core and the hub core speak `TurnEvent` and ACP. The check is:

    grep -rl "protocol::a2a" crates --include=*.rs

which must list only files under those two paths (and `protocol` itself).
