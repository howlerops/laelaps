# M2B-review: M2b exit review (Remote Control and the mobile web page)

Done 2026-12-16 by the leader.

## Outcome

M2b is complete for everything a machine can check. Two items wait on a person and one pair moves
to M4:

- **M2B-006b** (goose against a real goose binary) and **M2B-020** (the real-device check: the
  Herdr phone app on a laptop omp session, a real sleep and a real push) are Jacob's. M2B-020 also
  needs a deployed hub (M2-015d, which waits on the Cloudflare secrets).
- **M2B-016/017** (handoff to and from a cloud workspace) are reviewed in M4-review, as this
  item's acceptance says.

## Parity doc

`docs/remote-control-parity.md` has a status and evidence for every Remote Control feature. This
review brought it up to date with what was built since it was written:

- typing in the terminal while a task runs is now queued (M2B-019a/c/d/e), so that row is done
  and gap 1 is marked fixed;
- the interactive `sm` takes `--permission-mode` (M2B-010c);
- every harness's ACP invocation was probed against the real CLI (M2B-006a), goose aside;
- macOS sleep is built and its FFI checked (M2B-004f);
- relaying private A2A agents is done (M2B-018);
- under rev 7 the phone client is the Herdr app, and our own native apps are dropped.

The rows left **partial** each name their gap: the web page has no "new session" picker and no
revoke button, checkpoint restore has no UI, and real sleep and real push are **real device**
rows for M2B-020. The background service mode stays **planned**.

## Each item

| Item | Title | Status | Evidence |
| --- | --- | --- | --- |
| M2B-002a | hub: scheduled sweep of expired queued commands and event_id/forwarded records (Cron Trigg | done | The Machine DO alarm runs MachineCore::sweep when the oldest outbox row, event_id record or forwarded record is due: offline, 7-day-old commands fail RunError{expired} (resume state cleared if one was on the wire); de... |
| M2B-004a | Tunnel durability: commit down commands on processed (not on receive), atomic restart_outb | done | merged 906be80; tunnel_client 37 + durability 15 passed on merged tree, protocol ok, clippy clean, tracer PASS. Client side is correct; leader review found the bridge still calls store.commit_down_frame on receipt (ru... |
| M2B-004b | runner: wss:// tunnel (rustls + webpki roots on tokio-tungstenite) | done | merged adcf82c; runner tests all ok on merged tree (tunnel_tls 5, tunnel_client 37, tls unit 3), no openssl-sys, clippy clean, tracer PASS |
| M2B-004c | runner: presence{asleep} before OS sleep and TunnelSink::thread_open for locally started t | done | merged 8df4417; runner 65 passed 0 failed on merged tree (tunnel_client 45), clippy clean, tracer PASS |
| M2B-004d | runner: OS sleep hook calls SleepHint::asleep (macOS willSleep, Linux logind PrepareForSle | done | merged 17a420c; runner 70 passed 0 failed on merged tree (sleep_hook 2, tunnel_client 48), clippy clean, no openssl-sys. macOS watcher is a compiled-in TODO (not built here; CI down) -> M2B-004e |
| M2B-004e | runner: start the sleep watcher at startup with a logind delay inhibitor; macOS sleep watc | done | merged 01000f3; runner 102 passed (sleep_hook 7: hint before delay release), clippy clean, no openssl. macOS IOKit FFI not compiled (no apple target; CI-001) -> M2B-004f |
| M2B-005a | hub (security): enforce require_trusted_devices at the tunnel; rate-limit device code star | done | merged d99e1af; full verify: workspace 696 passed 0 failed, clippy native/live/wasm clean, no tokio runtime, hub-test devices 9 (429 + Retry-After live, untrusted tunnel 401) / machine_do / thread_do / authz PASS, tra... |
| M2B-005b | runner: sm logout / sm status; run mode builds TunnelClient from KeychainCredentials + sto | done | merged; runner fmt/clippy clean, cargo test -p runner 169 passed on merged tree; login tests incl. sm rc fake-hub dial |
| M2B-006a | Confirm each harness ACP invocation (claude-agent-acp, codex-acp, opencode acp, pi adapter | done | 2026-10-29 leader probe (ACP initialize, protocolVersion 1 answered): claude-agent-acp (@agentclientprotocol/claude-agent-acp 0.99.0), claude-code-acp (@zed-industries/claude-code-acp 0.16.2), codex-acp (@zed-industri... |
| M2B-006b | Confirm goose ACP invocation (goose acp) against a real goose binary; a real session/new p | blocked | - |
| M2B-006c | Local MCP config: resolve bare stdio commands to absolute paths, sse entries when the agen | done | merged 7d65ece; runner 112 passed (discovery 25), clippy clean. Warning texts not asserted (no tracing test subscriber) - minor, not filed |
| M2B-004f | runner: macOS sleep watcher builds and works (IOKit FFI checked against the SDK, a real sl | done | merged 96dba9a; runner sleep_hook 7 + sleep_logind 6 passed on merged tree; macOS compile error (Context clash) fixed, FFI checked by hand; macos CI job on 96dba9a pending; real Mac sleep/wake is human (steps in repor... |
| M2B-007a | sm rc follow-ups: permission mode applied before the first prompt; agent mcp_capabilities  | done | merged f0529f2; runner+sidecar 274 passed (server_mode 18: set_mode before first prompt, unadvertised mode fails without a prompt, http/sse MCP by caps, sweep, cancel/idle close), clippy clean, tracer PASS; leader che... |
| M2B-007b | sm rc: a prompt for a thread whose idle session was closed reopens it (recreate the worktr | done | merged 19c43de; workspace 779 passed (after leader test-race fix ac9179c in tunnel_client: a parallel fake hub's bind-then-register window), server_mode 23, hub-test thread_do/attachments PASS, authz PASS on re-run (c... |
| M2B-005c | hub (security): turning require_trusted_devices on closes live tunnels of machines that ar | done | merged tree verify16+17: fmt, clippy (native, live, wasm), workspace 836 passed --no-fail-fast, all 14 live suites incl. subscribe_ticket and HUB_DEV_FIXTURES=0 smoke, playwright pairing 9/9, e2e attachments PASS, tra... |
| M2B-007c | sm rc hygiene: control socket created under a 0700 dir (no umask window); delete an sm/<na | done | Control socket at <state>/control/rc.sock in a dir made 0700 before bind (also when it existed open); worktree records carry the base commit and a branch with no commits beyond it is deleted with its worktree (restore... |
| M2B-002b | hub: GET /v1/machines returns the client-api §5.1 shape (machine_id, presence{state,since} | done | merged tree verify16+17: fmt, clippy (native, live, wasm), workspace 836 passed --no-fail-fast, all 14 live suites incl. subscribe_ticket and HUB_DEV_FIXTURES=0 smoke, playwright pairing 9/9, e2e attachments PASS, tra... |
| M2B-008c | Spec decision: runner audit events reach the hub (trust granted/declined, dispatch refused | done | docs/specs/tunnel.md 3.6c defines the audit up frame; implementation filed as M2B-008d. Report: docs/ledger/reports/M2B-008c.md |
| M2B-008d | runner audit frame: protocol Frame::Audit, runner sends each audit.jsonl entry up when log | done | Frame::Audit; runner tunnel/audit_ship.rs ships audit.jsonl past a cursor; Machine DO writes runner.<action> rows once per event_id. runner tunnel_client audit test, hub lib 336, live machine_do 19 passed, e2e connect... |
| M2B-001 | protocol: tunnel frame types per SPEC-002 (types + tests only) | done | merged 8d32c8b; verify: tunnel_frames 20 + tunnel_seq 11 passed, hub wasm32 OK, no tokio runtime; workspace 71 tests, clippy clean |
| M2B-001a | protocol: strict tunnel frame parsing + unknown command kind helper | done | merged a84e6ca; verify: tunnel_strict 10 + tunnel_frames 20, protocol 142, wasm32, clippy clean; workspace + tracer green after merge |
| M2B-002 | hub: Machine Durable Object (tunnel endpoint, presence, offline queue, ack) + agents.kind  | done | merged 6d2d634 + fix c8d9b4d; cargo test --workspace 0 failed; hub wasm clippy clean; no tokio runtime; hub-test machine_do 9 + thread_do + authz PASS; tracer PASS on real Machine DO (bundle 643 KiB gzip); leader read... |
| M2B-003 | sidecar: HostMode trait (local / sandbox); sidecar is the runner-core library | done | merged 99b65cc; verify (forced recompile): host_modes 14, sidecar 81, runner depends on sidecar, clippy clean |
| M2B-004 | runner: tunnel client with reconnect/backoff/resume | done | merged 51725de; tunnel_client 34 passed x2 on merged tree (worker 6 runs), runner+protocol ok, clippy clean, tracer PASS on the new client vs real Machine DO; leader read credential handling (header only, dropped afte... |
| M2B-005 | runner: `sm login` device-code pairing + trusted device + keychain | done | merged 0ed5a67; hub+runner 251 passed, clippy native/live/wasm clean, no tokio runtime, hub-test devices 6 / machine_do / authz PASS, tracer PASS, no openssl-sys. require_trusted_devices not enforced at the tunnel yet... |
| M2B-006 | runner: local harness discovery + local logins/MCP passthrough | done | merged b316bb5; runner 97 passed (discovery 15), clippy clean; invocations are table data, unconfirmed offline -> M2B-006a |
| M2B-007 | runner: `sm rc` server mode (spawn, capacity, permission mode, names, --continue) | done | merged 7e31975; runner+cli 137 passed (server_mode 11: dispatch, capacity, harness_missing, worktree, --continue, respawn after kill, permission mode), clippy clean, no openssl, hub-test thread_do/machine_do, tracer P... |
| M2B-008 | runner: workspace trust prompt + remote-terminal opt-in | done | merged 3c20d5a; trust 12 tests (prompt+persist, home/root never stored, workspace_untrusted dispatch starts no agent, canonical paths, sm trust/untrust), runner tests in the 412, clippy clean, tracer PASS |
| M2B-009 | runner: session URL, QR code, `sm mobile`, auto-connect setting | done | merged; qr 7 passed, runner 169 passed; sm rc wiring split to M2B-009a, autoConnect to M2B-010 |
| M2B-010 | runner: interactive TUI shared with remote devices (`sm --rc`) | done | merged; workspace clippy clean, cargo test -p runner 220 passed (tui 40) on merged tree; hub arbitration of local answers split to M2B-010a, tunnel path e2e to M2B-010b |
| M2B-011 | runner: local checkpoints as shadow git commits | done | merged 8c932b6; shadow_git 6 passed x2 on merged tree, clippy clean, tracer PASS; leader read restore (only non-ignored added paths removed, -z parsing) |
| M2B-011a | runner checkpoint: encode thread ids that git refnames reject (protocol ids allow ":") | done | merged eba1bf6 + leader fix 5a89c03 (validate ids in list/restore/diff; test mutation-checked); shadow_git 11 passed, clippy clean; worker mutation-checked CAS ([1,1,1,1] without old value) |
| M2B-012 | Attachments from phone → local files / image blocks | done | merged tree verify16+17: fmt, clippy (native, live, wasm), workspace 836 passed --no-fail-fast, all 14 live suites incl. subscribe_ticket and HUB_DEV_FIXTURES=0 smoke, playwright pairing 9/9, e2e attachments PASS, tra... |
| M2B-013 | Dispatch: start a task on a chosen machine (+ client Where picker, machines list) | done | merged d628304; leader verify on v2 (with M3-003): clippy hub+client-gpui clean; client-gpui 344 passed 0 failed; shell/onboarding/machines 3/3; hub 345 passed; hub-test dispatch 5 passed + machine_do PASS; e2e app PA... |
| M2B-013a | desktop: presence beyond online/offline (asleep) in the Where picker and waiting banner; i | done | dropped: rev 7 D2 (Herdr app is the main app; gpui desktop parked on gpui-final, native mobile dropped) |
| M2B-014 | Presence + reconnect notifications on the phone | done | merged tree verify19: fmt, clippy workspace + wasm, workspace tests 860/0 --no-fail-fast, live machine_do/devices/presence_notify/smoke PASS, tracer PASS |
| M2B-015 | Desktop app embeds the runner (Connect-to-phone toggle) | done | merged 21896e8; leader verify on v2: clippy client-core/gpui/runner clean; client-core+client-gpui 410 passed 0 failed; runner 253 passed; attachments+shell+local 10/10 runs (leader fixed order-racy attachments assert... |
| M2B-015a | tunnel + hub: thread detach/close frame so a disconnected local session leaves the phone t | done | thread_close frame: a local session that stops sharing is detached (tasks.detached_at, migration 0020) and leaves the thread list until thread_open attaches it again; detached=true lists it. Spec tunnel.md 3.4a, clien... |
| M2B-015b | desktop: start/attach a local session from New task (Where: This computer), show its trans | done | dropped: rev 7 D2 (Herdr app is the main app; gpui desktop parked on gpui-final, native mobile dropped) |
| M2B-015c | desktop: enroll this computer from the app (runner login flow with a device-code UI); onbo | done | dropped: rev 7 D2 (Herdr app is the main app; gpui desktop parked on gpui-final, native mobile dropped) |
| M2B-015d | embedded runner: accept dispatch from the phone (server mode in process) and guard against | done | dropped: rev 7 D2 (Herdr app is the main app; gpui desktop parked on gpui-final, native mobile dropped) |
| M2B-018 | Runner relays private BYO A2A agents through the tunnel | done | leader; runner relay tests 6/6, hub relay tests 4/4, live relay_live PASS, tracer PASS (hub 1,008,749 B) |
| M2B-019 | E2E: start on computer, continue from the phone (mobile web + headless client), survive a  | done | merged; on merged tree: cli clippy clean, cargo run -p cli -- e2e rc PASS (116s), playwright rc.spec.js 4/4 |
| M2B-020 | Real-device check: Herdr phone app on your laptop omp session, plus a push approval from t | blocked | - |
| WEB-001 | web: mobile web page — pairing (QR / device code) + session list with presence | done | merged 185badb; leader verify: playwright pairing.spec 9 passed (QR redeem + confirm, decline revokes, device code, slow_down, 401, sign-out, list with presence, live update) at 390x844 against wrangler dev; hub+runne... |
| WEB-002 | web: transcript rendering for every TurnEvent variant | done | merged; on merged tree: hub clippy clean, playwright transcript+pairing 18/18 |
| WEB-003 | web: composer with attachments + Allow/Deny + Stop | done | merged; playwright composer+transcript+pairing 32/32 on merged tree |
| WEB-004 | web: PWA + Web Push | done | merged; full playwright 40/40 on merged tree (pwa, composer, transcript, pairing) |
| M2B-016 | Handoff: Continue in cloud (local → sandbox workspace) | todo | - |
| M2B-017 | Handoff: Pull to my computer (cloud → local) | todo | - |
| M2B-005f | hub: Machine DO disconnect action (close the tunnel with auth_revoked without marking the  | done | merged tree verify19: fmt, clippy workspace + wasm, workspace tests 860/0 --no-fail-fast, live machine_do/devices/presence_notify/smoke PASS, tracer PASS |
| M2B-005g | runner: sm logout revokes the machine at the hub before wiping (DELETE /v1/devices/self wi | done | sm logout sends DELETE /v1/devices/self with the stored credential (10 s timeout; 401 counts as already revoked), then wipes; unreachable or refused hub: wiped anyway and the message says an admin must revoke. The hub... |
| M2B-009a | runner: sm rc prints the session URL for each session it starts and the spacebar toggles i | done | merged attempt 2; runner+cli clippy clean, cargo test -p runner 177 passed; qr tests incl. trust answer through the key reader |
| M2B-014d | notify: machine_back goes to every subscription of each user (like the other kinds) and it | done | verify20 on the merged tree after a clean rebuild: fmt, clippy (workspace, live, wasm), workspace 939/0, every live hub suite PASS (attachments re-run after a cold-start timeout), smoke with dev fixtures off, all play... |
| M2B-014c | hub tests: one shared live-test helper module (tunnel client, fake runner, fake push servi | done | Shared hub test helpers in crates/hub/tests/common (tunnel and push); the live suites use them. hub-test suites pass. Report: docs/ledger/reports/M2B-014c.md |
| WEB-003a | web: queue picked attachments offline (IndexedDB) and upload them when back online | done | dropped: rev 7 D3 (web/ is retired by the nsh app, M7-009) |
| WEB-005 | web: push settings screen (classes incl. machine_back, muted threads, quiet hours via GET/ | done | dropped: rev 7 D3 (web/ is retired by the nsh app, M7-009) |
| WEB-004a | web: generate the sw.js shell list and cache version from the files in web/ (a check fails | done | dropped: rev 7 D3 (web/ is retired by the nsh app, M7-009) |
| M2B-010a | hub+tunnel: an interrupt answer typed in the sm TUI is arbitrated by the Thread DO (first  | done | verify20 on the merged tree after a clean rebuild: fmt, clippy (workspace, live, wasm), workspace 939/0, every live hub suite PASS (attachments re-run after a cold-start timeout), smoke with dev fixtures off, all play... |
| M2B-010b | cli e2e tui: sm TUI session with acp-mock against wrangler dev (/rc registers, a phone pro | done | dropped: superseded by M2B-019 (e2e rc drives the sm --rc session over the real tunnel, cut and restore) and M2B-019b (rendered screen, hand-typed /rc) |
| M2B-010c | sm TUI: --permission-mode and harness flags; live tunnel state in the header; local author | done | sm takes --rc [name], --permission-mode and --agent; TunnelSink::link_state feeds the header (on, connecting, offline) while shared; the hub stores events by the runner terminal person as the paired user. runner tests... |
| M2B-010d | tunnel: interrupt_answer_result survives a reconnect (the hub re-sends the stored verdict  | done | The runner queues again each answer still waiting whose frame the hub processed (same answer_id, new frame) on every connection; the Machine DO sends every interrupt_answer, a seen event_id too, to the Thread DO, whos... |
| M2B-010f | tui: answer without blocking the screen (the verdict arrives as a feed item, no inline wai | done | A shared answer returns at once (AnswerResult::Pending); the hub verdict comes back as Feed::Answered, so the screen keeps working while it waits. tui 57 passed incl. the_screen_keeps_working_while_a_shared_answer_wai... |
| M2B-010e | hub: a terminal answer is attributed to the paired user (resolved_by carries the user id,  | done | Provision stores the pairing user (approver or registering admin); terminal answers and runner prompts are by that user, name terminal, device the machine; local:<machine> only for a machine provisioned before this. N... |
| WEB-006 | web: GitHub sign-in (PKCE verifier in sessionStorage, /#/auth/github?code= handling) and a | done | merged; playwright full suite 49 passed + pwa.spec 9/9 re-run (the 1 failure was ERR_INSUFFICIENT_RESOURCES with the disk full, not code) |
| M2B-019a | runner tui: a line typed while a task runs is queued behind it (like a phone prompt at the | done | merged with the leak fix; runner tui 48 passed; e2e rc PASS on merged tree (after leader fix of the strip-tool copy) |
| M2B-019b | cli e2e rc renders the TUI screen (ratatui TestBackend via a runner::tui test driver) and  | done | runner::tui::render::screen_text draws on a TestBackend; e2e rc types /rc by hand and asserts remote: off/on, the phone message, the approval answered by usr_dev, remote: on (offline) during the cut and remote: on aft... |
| WEB-006a | web cleanup: GitHub sign-in and members code in their own modules (added to the sw.js shel | done | dropped: rev 7 D3 (web/ is retired by the nsh app, M7-009) |
| M2B-019c | runner tui: when a task ends, a queued local line and a phone prompt queued at the hub do  | done | merged-tree verify after the restart: clippy (client-gpui, runner, cli) clean, client-gpui+runner tests 286/0, e2e rc PASS; interim settle window, hub ordering in M2B-019d |
| M2B-019d | tunnel/hub: a runner-typed prompt in a shared session is enqueued at the hub (up frame) an | done | merged; clean-target verify: clippy workspace + wasm, workspace tests 1024/0, live machine_do + thread_do PASS, e2e rc PASS |
| M2B-019e | runner tui: a runner-typed line the hub nacks is shown as a notice and kept (re-queued or  | done | merged 392172b; runner tests |
| M2B-019h | runner tunnel: integration test that a nacked prompt_submit reaches the host (tunnel_clien | done | merged; leader verify on v2: cargo test -p runner --test tunnel_client 52 passed 0 failed; worker mutation check (refuse_prompt line removed -> test fails) |
| M2B-019f | hub: a task the runner started before /rc counts as busy, so the first shared prompt queue | done | merged; clippy hub/runner/protocol/cli + wasm clean, tests 732/0, live machine_do PASS, e2e rc PASS on merged tree |
| M2B-019g | runner: TunnelSink::thread_open takes the running task; tui/host.rs stops building the fra | done | TunnelSink::thread_open_running is the one builder of thread_open (optional running_task); thread_open and the TUI host open_running call it. runner tests pass, new tunnel_client test, e2e rc PASS. Report: docs/ledger... |

## Verify

- `cargo test --workspace`: pass (123 test binaries, no failures)
- `cargo run -p cli -- e2e rc`: PASS in 93 s (seq 1..53 without a gap, each message and reply
  once, both approvals resolved once)
