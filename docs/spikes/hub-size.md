# Spike: hub wasm size breakdown (MVP-000c)

Question: why is the hub Worker bundle about 3x the Cloudflare spike (147,705 bytes gzip),
and which parts can be cut? Spike numbers: [cloudflare.md](cloudflare.md).

Hypothesis from MVP-000a: `protocol` pulls in `agent-client-protocol-schema` (ACP types), and
that code is what makes the hub large. **Measured: the hypothesis is wrong.** The ACP mapper
and the ACP schema types are not in the hub binary at all (dead-code eliminated by LTO and
wasm-ld). The bytes are the wasm name section, the hub's own code, and serde and workers-rs
glue. Details below.

## Measurement setup

- Commit: `9d581fe` (branch `worktree-agent-ab0fbc64617a1ae88`, from `v2`). Source of the hub
  and protocol unchanged by this item, so "before" and "after" are the same tree.
- Profile: `[profile.wasm-release]` (root `Cargo.toml`: `opt-level = "z"`, `lto = true`,
  `codegen-units = 1`, `strip = false`), via `worker-build --profile wasm-release` from
  `crates/hub`, RUSTFLAGS unset (`env -u RUSTFLAGS`).
- Tools: twiggy 0.8.0 (`cargo binstall twiggy`), gzip -9 (same as the tracer's `gzip_size`).
- Commands:

  ```
  cd crates/hub && worker-build --profile wasm-release
  twiggy top -n 30 build/index_bg.wasm
  twiggy dominators -d 3 -r 40 build/index_bg.wasm
  cargo run -p cli -- e2e tracer     # prints the gzip bundle
  ```

## Before (this tree, measured 2026-10-28)

| Item | Raw bytes | gzip -9 bytes |
| --- | ---: | ---: |
| `build/index_bg.wasm` | 2,048,503 | 579,274 |
| `build/index.js` | 38,257 | 8,631 |
| **Bundle (index.js + index_bg.wasm)** | 2,086,760 | **587,905** |

Ratio to the spike (147,705 gzip): **about 4.0x**. The spike's raw wasm was 487,908 bytes; the
hub is 4.2x that.

Note on MVP-000a: its report measured 1,462,185 raw / 412,371 gzip for the same profile. The hub
has grown since then (about +586 KB raw on the same profile). The 412 KB figure is stale.

## Breakdown: twiggy top 30 (before)

Shallow bytes, `twiggy top -n 30 build/index_bg.wasm`. Long generic names are cut to 150 chars.

```
    Bytes     %     Item
   678438   33.12%  "function names" subsection
    44503    2.17%  js_sys::futures::future_to_promise<TracerHub::websocket_message closure ...>
    43523    2.12%  core::panic::unwind_safe::AssertUnwindSafe<Thread::fetch closure ...>
    24416    1.19%  js_sys::futures::future_to_promise<TracerHub::fetch closure ...>
    20756    1.01%  hub::workspace_do::dev::dev_rpc as axum Handler::call closure
    20684    1.01%  protocol::turn_event::event::Event as Serialize::serialize (serde_json)
    19403    0.95%  data segment ".rodata.2"
    15724    0.77%  serde_json::ser::to_vec<protocol::turn_event::Envelope>
    13927    0.68%  <f64 as core::fmt::Display>::fmt
    13918    0.68%  "data names" subsection
    12442    0.61%  js_sys::futures::future_to_promise<hub::worker::_worker_fetch closure ...>
    11989    0.59%  <http::header::name::StandardHeader>::from_bytes
    11037    0.54%  <url::host::Host<Cow<str>>>::parse_cow
    10984    0.54%  data segment ".rodata.181"
    10265    0.50%  hub::threads::routes::forward as axum Handler::call closure
     9631    0.47%  hub::auth::routes::bootstrap as axum Handler::call closure
     9266    0.45%  data segment ".rodata.440"
     9061    0.44%  protocol::tunnel::types::ContentPart as Deserialize (serde_wasm_bindgen)
     8270    0.40%  data segment ".rodata.882"
     8246    0.40%  protocol::mapping::acp_turn::validate::SequenceValidator::push
     8129    0.40%  hub::threads::core::ThreadCore<SqlStore>::append_inner
     7852    0.38%  axum::routing::path_router::PathRouter::set_node
     6456    0.32%  hub::auth::routes::issue as axum Handler::call closure
     6251    0.31%  hub::threads::core::ThreadCore<MemoryStore>::append_inner
     6230    0.30%  protocol::turn_event::event::RunOutcome as Deserialize
     5918    0.29%  hub::threads::sqlite::from_json<hub::threads::store::TaskRecord>
     5401    0.26%  serde_json::value::Value as Deserializer::deserialize_struct (Envelope)
     5321    0.26%  protocol::tunnel::frame::Frame as Serialize::serialize
     5291    0.26%  serde ContentDeserializer::deserialize_any (Command)
     5236    0.26%  data segment ".rodata.377"
  989935   48.32%  ... and 4849 more rows
 2048503  100.00%  total (4879 rows)
```

## Breakdown by crate (before)

Attribution is by the crate named first in each twiggy item (approximate: generic
instantiations are charged to the crate that names the type). Bytes are shallow.

| Crate (first name in item) | Bytes | Share |
| --- | ---: | ---: |
| (wasm name section, "function names") | 678,438 | 33.1% |
| `protocol` | 179,866 | 8.8% |
| `hub` | 163,576 | 8.0% |
| `core` (monomorphised generics, fmt, iter) | 152,360 | 7.4% |
| `js_sys` (future_to_promise glue) | 125,238 | 6.1% |
| `serde` | 118,401 | 5.8% |
| `serde_json` | 95,502 | 4.7% |
| `alloc` | 55,129 | 2.7% |
| `axum` | 37,179 | 1.8% |
| `url` | 30,522 | 1.5% |
| `http` | 29,084 | 1.4% |
| `worker` | 25,595 | 1.2% |
| `serde_wasm_bindgen` | 15,557 | 0.8% |
| data segments and other sections | the rest | |

Items under `protocol`, by module:

Rows whose symbol names mention each module (overlapping; includes generic instantiations
that the hub's own code causes, so these are upper bounds):

| Module | Bytes (rows mentioning it) | Used by hub? |
| --- | ---: | --- |
| `turn_event` (Event/Envelope serde, ids, time) | 225,079 | yes |
| `tunnel` (frames, commands, types) | 116,368 | yes |
| `mapping::acp_turn::validate` (SequenceValidator) | 11,418 | yes (`threads/core.rs`) |
| `mapping::acp_turn` mapper, `convert`, `state` | **0 bytes** (not in binary) | no |
| `acp` (re-export of `agent-client-protocol-schema`) | **0 bytes** (one 31-byte generic) | no |
| `a2a`, `agui` | 0 (modules are empty stubs) | no |

## Dominator view (before)

`twiggy dominators -d 3 -r 40` shows the largest retained trees are the wasm function table
(`table[0]`, 55.8%, not a useful split) and the `future_to_promise` wrappers for
`Thread::fetch` (143,118 bytes retained, 7.0%) and `TracerHub::websocket_message` (79,827,
3.9%). These are the Durable Object and Worker entry points; their retained size is the
handler code they pull in (axum routing, serde, the tunnel and turn-event types), not any one
dependency.

## What was tried

1. **Gate the ACP schema out of wasm32 (the MVP-000a suspect).** Not done, and not worth doing
   for size. Twiggy shows the schema crate contributes 31 bytes to the hub binary. LTO and
   wasm-ld already remove the unreferenced ACP mapper and schema code. Gating `protocol::acp`
   would still not compile the hub, because `protocol::mapping::acp_turn` (which the hub needs
   for `SequenceValidator`) imports `crate::acp` at `acp_turn.rs:32`. The validator itself
   (`acp_turn/validate.rs`) uses only `crate::turn_event` and std; it is only reachable through
   the `acp_turn` module file, which is not in this item's allowed paths. Gating ACP for the
   dependency graph (compile time, and `serde_with`/`strum`/`derive_more`/`convert_case`
   pulled in by the schema crate) needs `validate` moved out of `acp_turn.rs` first. See
   discovered work.
2. **`strip = true` to drop the name section (33%).** Fails in worker-build 0.8.7 with
   "failed to generate catch wrappers" (wasm-bindgen externref), as
   [cloudflare.md](cloudflare.md) records. Reproduced here with
   `CARGO_PROFILE_WASM_RELEASE_STRIP=symbols`. The fix belongs in the root profile or in
   worker-build config, outside this item's allowed paths.
3. **Drop unused `worker` / `axum` features in `crates/hub/Cargo.toml`.** No candidate: `queue`
   (`#[event(queue)]` in `hub/src/worker.rs`), `d1`, `http`, `axum`, and axum `json` are all
   used.

## After

No source or manifest change was made under this item, so the after numbers equal the before
numbers. Re-measure after the discovered work lands.

| Item | Before (raw / gzip) | After (raw / gzip) |
| --- | ---: | ---: |
| `build/index_bg.wasm` | 2,048,503 / 579,274 | 2,048,503 / 579,274 |
| `build/index.js` | 38,257 / 8,631 | 38,257 / 8,631 |
| Bundle gzip (tracer) | | 587,905 |

## Biggest contributors, in order

1. The wasm name section (`function names` + `data names`): 692 KB raw, 34% of the binary.
   Removable only with `strip` (blocked by worker-build 0.8.7) or by a wasm-opt pass that drops
   names.
2. Hub code (routes, Thread/TracerHub handlers, store): 164 KB, plus the monomorphised
   `future_to_promise` glue (`js_sys`, 125 KB).
3. `protocol` (turn_event and tunnel serde impls): 180 KB first-crate attribution. The ACP code is
   not part of this (0 bytes).
4. serde and serde_json monomorphised for the protocol types: about 215 KB combined.
5. axum, http, url, worker glue: about 120 KB combined.

## Discovered work

- Move `SequenceValidator`, `Rule`, `SequenceError`, `validate_sequence` and `validate_complete`
  out of `mapping/acp_turn.rs` into a module that does not import `crate::acp` (e.g.
  `mapping/validate.rs`, re-exported from `acp_turn` for compatibility). Then gate `protocol::acp`,
  `mapping::acp_turn` and the optional `agent-client-protocol-schema` dependency behind a default-on
  `acp` feature that the hub disables. Expected wasm size change: about 0 bytes; expected gain:
  smaller hub dependency graph and compile time.
- Root `Cargo.toml` `[profile.wasm-release]`: find a way to drop the name section without
  `strip = true` (for example a wasm-opt pass in worker-build config, or a worker-build version
  that fixes the externref catch-wrapper error). Expected gain: about 690 KB raw, about 1/3 of the
  binary. This is the largest single lever found.

## After MVP-000f (2026-10-28)

The `name` and `producers` custom sections are dropped after `worker-build` by
`cli wasm strip-names` (crates/cli/src/wasm.rs). The step is the second command of the
`[build]` command in `crates/hub/wrangler.toml`; the tracer runs the same function after
`worker-build`. Every other section is copied byte for byte, so code offsets do not change.
`strip = true` is still not used.

Measured with `cargo run -p cli -- e2e tracer`, on this tree, in the same run conditions as the
"Before" section (the tree is the commit before this change, `ccb4417`, for "before"):

| Item | Before raw / gzip -9 | After raw / gzip -9 |
| --- | ---: | ---: |
| `build/index_bg.wasm` | 2,357,973 / 663,536 | 1,543,450 / 576,194 |
| `build/index.js` | 38,098 / 8,948 | 38,098 / 8,948 |
| **Bundle (tracer's gzip sum)** | | **672,484 before, 585,142 after** |

- Wasm raw size: -814,523 bytes (-34.5%). The name section is about a third of the raw binary,
  as twiggy showed.
- Bundle gzip: -87,342 bytes (-13.0%). The name section compresses well (about 7.6:1 with gzip
  -9), so it is only about 87 KB of the gzip bundle.
- **Target not met:** the item asked for at least 25% smaller gzip bundle (at most 504,363 bytes).
  Dropping the name section alone cannot reach it; the rest of the gzip bundle is hub, protocol,
  serde, axum and workers-rs code, which this item may not change. See the MVP-000f report for
  the blocked_on note.

## After M5C-002 (2026-12-16)

The flow engine (crates/flow: the step state machine, `serde_yaml_ng` and the `cel` interpreter with
its ANTLR parser) took the hub over the 1 MiB budget when the Flow DO was in the hub. Measured on
this tree with worker-build and `cli wasm strip-names`, gzip -9 of `index_bg.wasm` plus `index.js`:

| Hub build | Bundle gzip -9 |
| --- | ---: |
| main before M5C-002 (with M2-007b AG-UI) | 981,339 |
| with the Flow DO and the whole flow crate | about 1,356,000 |
| the same, CEL stubbed out | 1,154,549 |
| the same, CEL stubbed and YAML replaced by JSON | 1,077,679 |

So CEL is about 200 KB, YAML about 77 KB and the engine itself about 96 KB of the gzip bundle; even
without CEL and YAML the hub was over budget. The Flow DO moved to its own Worker, `sm-hub-flows`
(crates/flows-worker), which the hub binds by `script_name` like the Workspace DO. The tracer now
builds and checks both bundles: the hub at 980,079 bytes (957.1 KiB) and the Flow DO Worker at
536,234 bytes (523.7 KiB), both under 1,048,576.

The hub has about 67 KB of gzip headroom left. The next large hub feature should check the tracer's
number before it lands, and the per-crate table above is the place to look for savings.

## After M1A-005a (2026-12-16)

The hub grew with each P6 feature; the tracer's numbers (gzip -9 of `index_bg.wasm` plus
`index.js`, after `cli wasm strip-names`):

| Hub after | Bundle gzip -9 |
| --- | ---: |
| M5C-002 (Flow DO moved out) | 980,079 |
| M5C-010 flow turns (PR 38) | 985,004 |
| M5C-013 flow triggers (PR 39) | 1,011,155 |
| M1A-005a A2A out, first build | 1,057,679 |
| M1A-005a as merged | 1,048,230 |

A2A out added about 46 KB at first. Taking pieces out one at a time showed about 8 KB for the key
and agent admin routes, about 21 KB for the JSON-RPC path after key auth (4 KB of it the task projection) and the rest for the route,
key auth and the card. These trims brought it under the budget, with no behaviour change:

- `a2a-edge` reads `SendMessage` params by hand (`SendParams`) instead of deserializing
  `SendMessageRequest`, and builds the JSON-RPC answer as a `Value`, so `Response<T>`'s flattened
  serializer is not made once per result type.
- The agent's workspace is checked by hand, not by deserializing `tunnel::Workspace`.
- One `ThreadDo::post` serves create and prompt; `put_agent` reads its answer with
  `agent_by_id`.
- `a2a::routes::run` awaits the JSON-RPC handler and the admin handler as boxed futures, so their
  state machines are not inlined into the route's (about 2 KB). Boxing is not a general win:
  boxing each admin route separately, or the Machine DO's `driver::handle_text`, made the bundle
  1.4 to 2.7 KB larger. Measure each one.
- Replacing `json!` with a small object builder made it 550 bytes larger, so `json!` stays.

**The hub is full: about 350 bytes of headroom.** The next hub feature needs room first. The
plan is an A2A Worker (`sm-hub-a2a`, like `sm-hub-flows`) for the A2A edge out and the A2A edge
in (M2-004 registry, M2-005 ingest), which the hub reaches by a service binding. Two things to
design first: the A2A Worker needs the Thread DO (bound by `script_name = "sm-hub"`) while the
hub binds the A2A Worker, and Cloudflare deploys a binding's target before the Worker that binds
it, so the two cannot bind each other on a first deploy; and the hub crate exports its
`#[event]` handlers and DOs, so a second Worker cannot depend on it as it is. A small
`hub-core` library crate (Db, auth, threads API types) with two thin Worker crates on top is the
likely shape. Until then, the largest functions (twiggy) are the Thread DO's `fetch` (about
131 KB raw) and the Machine DO's `enqueue` (about 114 KB raw).

## After M2-004a (2026-12-16)

The A2A routes moved to a Worker of their own, `sm-hub-a2a` (`crates/a2a-worker`), which the hub
forwards to through the service binding `A2A` (`crates/hub/src/a2a/forward.rs`). No `hub-core`
crate was needed: the hub crate gained a default `worker` feature that gates its `#[event]`
handlers and its Durable Object classes, and `a2a-worker` depends on it with
`default-features = false`, so it links the A2A routes and what they use and nothing else. The
two must never be built in one cargo command for wasm32 (feature unification would turn `worker`
back on and link the hub's entry points twice), so CI builds `a2a-worker` on its own.

| Worker | gzip -9 bytes | headroom under 1 MiB |
| --- | --- | --- |
| hub (`sm-hub`) | 1,014,893 | 33,683 |
| A2A (`sm-hub-a2a`) | 272,539 | 776,037 |
| flows (`sm-hub-flows`) | 563,328 | 485,248 |

The move freed about 33 KB in the hub, less than the 46 KB A2A added: the forwarder is about
4 KB, and the rest of the difference is code the A2A routes share with the hub (D1, auth, the
Thread DO client), which both Workers now carry. The item's target was 40 KB of headroom, so the
last 7 KB is a follow-up (M2-004b). The cheapest candidate is the GitHub sign-in routes
(`auth::github_routes`, about 37 KB raw, its callback alone 19 KB), which need only D1, two vars
and one secret, but its local tests pass those as `--var`, which reach only the first Worker of a
`wrangler dev` session, so the side Worker would need a `.dev.vars` file from `hub-test.sh`.
Boxing the trigger run handler's future saved 91 bytes and was not kept.

The A2A edge in (M2-004 registry, M2-005 ingest) goes into the A2A Worker, which has about
760 KB of room.

## After M2-004 (2026-12-16)

The agent registry (A2A edge in) runs in the A2A Worker, which grew by about 160 KB: the RSA,
P-256 and Ed25519 signature checks, the URL parser and the registry itself. The hub only gained
the `/v1/agents` forward and the migration.

| Worker | gzip -9 bytes | headroom under 1 MiB |
| --- | --- | --- |
| hub (`sm-hub`) | 1,013,803 | 34,773 |
| A2A (`sm-hub-a2a`) | 432,023 | 616,553 |
| flows (`sm-hub-flows`) | 563,328 | 485,248 |

## After M2-004b (2026-12-16)

The GitHub sign-in routes (`auth/github_routes.rs`: authorize, callback, token, the outbound
calls to GitHub) moved to the A2A Worker; the hub forwards their three paths like the A2A ones and
hands the `302`s back unfollowed (`redirect: manual`). The hub keeps the cron purge of expired
sign-in rows.

| Worker | gzip -9 bytes | headroom under 1 MiB |
| --- | --- | --- |
| hub (`sm-hub`) | 995,531 | 53,045 |
| A2A (`sm-hub-a2a`) | 457,556 | 591,020 |
| flows (`sm-hub-flows`) | 563,328 | 485,248 |

## After M7-016 (2026-12-18)

The UI profile (`uiprofile`: the hand-written schema check, contrast maths, secret shapes and the
`/v1/ui/profile` routes) first went into the hub and added about 51 KB, then 22 KB after
trimming (numbers read by hand instead of `str::parse::<f64>`, which brings core's float parser
and its tables; a small sin/cos instead of libm's; arrays instead of BTree maps; the schemas as
static assets; a rate limit binding instead of D1 windows). Main had grown by about 14 KB in
the meantime (PRs 78 and 81, the sandbox runner's credential and workspace sleep), so even 22 KB did not fit. The routes moved to the
A2A Worker; the hub forwards `/v1/ui/profile` and `/v1/ui/profile/{*rest}` and keeps their rate
limit (`RATE_LIMIT_UI_PROFILE`, in `observe`). The schemas are static assets at
`/v1/ui/schema/*` and reach no Worker.

| Worker | gzip -9 bytes (CI tracer) | headroom under 1 MiB |
| --- | --- | --- |
| hub (`sm-hub`) | 1,045,135 | 3,441 |
| A2A (`sm-hub-a2a`) | 677,357 | 371,219 |

The hub has under 4 KB left: the next hub feature needs room made first (more routes to the
A2A Worker, or another side Worker).

## Workspace runner routes to the A2A Worker (2026-12-19)

The next hub features (workspace create M4-002, auto-wake M1A-010, previews M1A-011) had no room:
main was 1,046,305 bytes gzip'd in the CI tracer, 2,271 under the budget. The workspace runner
routes (`POST`/`DELETE /v1/workspaces/{id}/runner`, `POST .../runner/wake`) moved to the A2A
Worker (`crates/hub/src/workspace_do/routes.rs`, merged into `a2a_router`); the hub forwards those
three paths like `/v1/ui/profile` (named one by one: it keeps `/v1/workspaces/{id}/image`). The A2A Worker gained the `WORKSPACE` binding
(`sm-workspace`) and already had `MACHINE` and `DB`. The Machine DO's keep-alive touch stays in
the hub.

Local measurement (`cargo build -p hub --lib --profile wasm-release`, custom sections stripped,
gzip -9; CI's wasm-opt build runs about 6 KB higher): 1,040,074 before, 1,024,404 after, so about
15.7 KB freed. New workspace routes go to the A2A Worker too.

## What wasm-opt does to gzip (2026-12-27)

`worker-build` runs `wasm-opt -O` after wasm-bindgen, also for a custom profile. That makes the wasm
smaller, but the bundle bigger once it is gzip'd, and gzip'd is what the budget counts: the passes
that share and reorder locals and rewrite expressions leave code that looks less alike from one
function to the next. The A2A Worker's `index_bg.wasm` on main (c55388ed), after `strip-names`:

| wasm-opt | raw | gzip -9 |
| --- | ---: | ---: |
| `-O` (the default, until now) | 2,594,011 | 1,007,275 |
| `-Oz` | 2,559,377 | 1,008,665 |
| off | 2,855,434 | 960,812 |
| only passes that take code away (now) | 2,767,117 | 947,603 |

The passes are named in each Worker crate's Cargo.toml (`[package.metadata.wasm-pack.profile.custom]`,
which worker-build reads for `wasm-release`). Inlining is not among them: with it the same bundle is
1,129,553. Bundles (`index_bg.wasm` and `index.js`), before and after:

| Worker | before | after | headroom under 1 MiB |
| --- | ---: | ---: | ---: |
| hub (`sm-hub`) | 1,043,404 | 979,321 | 69,255 |
| A2A (`sm-hub-a2a`) | 1,015,936 | 956,317 | 92,259 |
| flows (`sm-hub-flows`) | 604,297 | 566,893 | 481,683 |

No code changed. The raw wasm grew by about 7%; how long a Worker takes to start on Cloudflare with it
is in the deploy's output (`Worker Startup Time`), and was not measured before this went in. When room
runs out again, moving routes to the flows Worker is the next step: it has the most left.

## No Unicode tables for host names (2026-12-29)

The A2A Worker was 20 bytes over the budget. `url` reads every host name through `idna`, whose tables for
names that aren't ASCII (ICU4X, `idna_adapter` 1.2) were 42 KB of each gzip'd bundle that parses URLs.
`idna` lets the lock file choose its tables: `idna_adapter` is pinned to 1.0.0 in `Cargo.lock`, which has
none (`cargo update -p idna_adapter --precise 1.0.0`). A host name with letters outside ASCII is now
refused wherever the workspace parses a URL, in the runner too; its `xn--` form still works. A plain
`cargo update` brings the tables back.

| Worker | before | after | headroom under 1 MiB |
| --- | ---: | ---: | ---: |
| A2A (`sm-hub-a2a`) | 1,048,596 | 1,006,007 | 42,569 |

## Functions that look alike, side by side (2027-01-02)

Comments on an idea's page (IDEA-046) brought the A2A Worker to 1,053,337 bytes, 4,761 over the budget. gzip
finds a repetition only in the last 32 KB, and the compiler's order spreads the copies of one generic
function over 3 MB. `wasm-opt --reorder-functions-by-name`, after the other passes and while the names are
still there, puts them next to each other. No code changes, and no function is more or less. Sorting them by
how often they are called (`--reorder-functions`) does the opposite: 56 KB more.

| A2A Worker, `index_bg.wasm` after `strip-names` | gzip -9 |
| --- | ---: |
| the passes until now | 1,042,969 |
| with `--reorder-functions-by-name` | 992,897 |
