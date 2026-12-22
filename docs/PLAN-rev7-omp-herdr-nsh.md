# sprite-machine rev 7 (proposal): oh-my-pi harness, Herdr app as the main client, nsh.dev for our own screens

> Status: **accepted, 2026-12-15**. Jacob chose all five decisions (D1–D5); see
> [ADR 0002](adr/0002-rev7.md). Where this file and `docs/PLAN-v2-ade.md` differ, this file wins.
>
> Starting point: `main` at `65c7be3` (2026-11-10, CI green). Ledger 192/364 done:
> P0, P1 done; P2 66/71; P3 68/69; P4 4/94; P5 0/32; P6 0/28; P7 1/17.

## 1. What the three tools are (checked 2026-12-15)

| | oh-my-pi (`omp`) | Herdr app (+ herdr-core `hc`, Herdr TUI) | Native Shell (nsh.dev) |
|---|---|---|---|
| What | Terminal coding agent, fork of Pi, "with the IDE wired in" (LSP, DAP, hashline edits) | Runtime/multiplexer for coding agents: desktop app (macOS arm64, Linux, Windows) and phone apps (iPhone, iPad, Android) over a Rust core | Rust UI engine; apps in TSX (QuickJS on device) or Rust; native widgets per platform |
| Maker, license | can1357 / Stencil Labs, MIT | herdrdev, Apache-2.0 (app, core and TUI) | Longbridge (same maker as gpui-component), Apache-2.0 |
| Version | npm `@oh-my-pi/pi-coding-agent` 19.6.1, needs Bun ≥ 1.4.4 | Herdr TUI 0.9.5; herdr-core 0.1.x | 0.9.0 |
| Embedding surface | `omp acp` (ACP v1), `omp --mode rpc` (NDJSON), TS SDK (`createAgentSession`), TS extensions | `hc` CLI + JSON-RPC 2.0 over a local socket or stdio (`ssh box hc connect`); machines over SSH or any byte pipe (`hc machine add --via <cmd>`); templates in `~/.config/herdr-core/templates/`; OSC 7501 status protocol; JS mods in `~/.config/herdr-app/mods/` | Targets macOS, Windows, Linux, iOS, Android, web (static), terminal (ratatui), and GPUI (`AppView` inside a gpui app); Rust modules via `nshm` |
| Provider sign-in | `/login`: OAuth for Anthropic, OpenAI Codex, GitHub Copilot, Cursor; API keys for 60+ others; local models; stored under `~/.omp` | none (agents bring their own) | n/a |
| Phone / remote | `/collab` relay sessions | Phone talks straight to your machines over SSH (Tailscale works); no account; "terminals never pass through us" | n/a |

**Spike result (this session):** `omp acp` from npm 19.6.1 answers ACP `initialize` with
`protocolVersion: 1`, `loadSession`, session `list/fork/resume/close`, MCP http+sse,
image prompts, steering, and an auth method "use existing local credentials under
`~/.omp`". `session/new` returns `mode` (default/plan) and `model` config options. So omp
plugs into the existing runner as a plain ACP harness; the `pi-acp` adapter is not needed
for it.

Herdr TUI already ships an omp integration (`herdr integration install omp`) that reports
state and session id and resumes with `omp --resume=<session>`.

Sources: oh-my-pi README (github.com/can1357/oh-my-pi), herdr.dev, herdr.dev/faq,
herdr.dev/tui/docs/integrations, herdr socket-api docs (github.com/herdrdev/herdr),
herdr-core docs (context7 mirror), nsh.dev and nsh.dev/llms.txt.

## 2. How they meet what we have

- **Harness.** The runner speaks ACP to any harness (`crates/runner/src/harness/mod.rs`).
  omp is one new row: `omp acp`. Mapping, approvals, checkpoints, tunnel and hub all keep
  working. omp's extras (steering, fork) map to existing or planned TurnEvent/ACP paths.
- **Herdr overlaps our clients, not our backend.** Herdr app already gives a desktop app,
  phone apps, live terminals, "needs you" state and multi-machine sidebars with no account.
  That is most of P3 (gpui desktop app), all of P7 native mobile, and the Remote Control
  half of P2. It has no cloud sandboxes, no push relay, no structured approvals, no
  fleet/A2A, no flows. Those stay ours.
- **nsh.dev overlaps our remaining screens.** One TSX codebase could build the screens
  Herdr will never have (inbox across machines, approvals queue, sandboxes, flows graph,
  settings) as: a terminal UI that runs in a Herdr pane (`sm ui`), the hub's static web page
  (replacing `web/`), and a desktop window. nsh also has a GPUI backend, so its screens can
  sit inside the existing gpui app if we keep it.

## 3. Recommended direction

1. **omp is the default harness.** Local and cloud. The other ACP harnesses stay
   supported; Loadout renderers and conformance do omp first.
2. **Herdr app is the main app** for desktop and phone. sprite-machine stops building its
   own general client. The gpui desktop app is frozen on a `gpui-final` branch and removed
   from `main`; native mobile (P7 M1b/M3-015/M3-016) is dropped.
3. **sprite-machine becomes the backend Herdr lacks**, all on the Cloudflare hub:
   - cloud sandboxes (P4) that show up in Herdr as machines;
   - `sm connect <machine>`: a byte pipe through the hub tunnel, so
     `hc machine add box --via "sm connect box"` reaches a laptop or sandbox with no SSH
     port and no Tailscale;
   - push notifications and structured approvals (answer from the lock screen);
   - fleet, A2A and AG-UI edges (P5); flows (P6).
4. **Two ways to run omp, one event stream.**
   - Interactive: omp's own TUI in a Herdr pane, plus a small omp extension
     (`@sprite-machine/omp-bridge`, TypeScript) that tees session events and permission
     requests to the local `sm` daemon over a unix socket. `sm` turns them into TurnEvents
     for the hub, so push and phone approvals work while you keep omp's full UX.
   - Headless: `sm` drives `omp acp` (cloud sandboxes, flows, dispatch from the phone).
5. **Provider sign-in at setup.** `sm setup` installs omp (and Herdr's omp integration),
   then walks the provider logins omp offers (Anthropic, OpenAI Codex, Copilot OAuth; API
   keys for the rest). Credentials stay in `~/.omp` on that machine and never go to the hub.
   Cloud sandboxes keep plan §4.3: a model key in Cloudflare Secrets Store, injected by the
   Workspace DO outbound handler, never inside the sandbox. Terms checked 2026-12-22
   (M4-008b, docs/ops/harness-login.md): a person may sign in to the unmodified Claude Code
   binary in their own workspace's terminal and use it there; Laelaps never holds the token and
   never drives omp or another harness with it.
6. **nsh.dev for every screen we still own**: `sm ui` (TUI in a Herdr pane), the hub web
   page, and optionally a desktop window, over `client-core` through an `nshm` Rust module.
   Gate: a spike must show nsh can hold a live hub subscription (WebSocket or streaming
   fetch) on TUI and web before `web/` is replaced.

## 4. Decisions for Jacob

| # | Decision | Recommendation | Cost of the other way |
|---|---|---|---|
| D1 | omp as the default harness (others stay) | **Yes** | none, it's one table row |
| D2 | Herdr app as the main app; freeze and remove the gpui desktop app; drop native mobile | **Yes** | keep finishing ~40 desktop/mobile items Herdr already covers |
| D3 | nsh.dev for our remaining screens (`sm ui`, hub web page), replacing `web/` once the spike passes | **Yes, behind the spike** | keep the plain JS web page and no terminal UI for inbox/flows |
| D4 | Keep the Cloudflare hub, narrowed to sandboxes, push/approvals, `sm connect`, fleet/A2A, flows | **Yes** | without it: no cloud sandboxes, no push, Tailscale required everywhere |
| D5 | Provider sign-in: OAuth/keys via omp at `sm setup` on your machines; Secrets Store key for cloud | **Yes** | subscription tokens in sandboxes need a terms check and a new secret path (done 2026-12-22, M4-008b: your own Claude Code sign-in in the workspace terminal, no secret path) |

## 5. What happens to the open ledger items (172 open)

- **Kept as is (hub, sandboxes, edges, flows engine): ~95.** All of P4 M0/M1a/M2/M4 except
  the client screens, P5 A2A/AG-UI/MCP/fleet/usage, P6 flows engine, netprofile, P7 PR flow,
  promote, signed `sm` releases.
- **Moved to the nsh app (M7): ~15.** M4-011a–e (timeline, terminal, files, preview,
  credentials screens), M5-016 (Loadout picker), M5C-015/016 (flow graph, editor),
  WEB-003a/004a/005/006a, M3-003b onboarding.
- **Dropped if D2 is yes: ~45.** The gpui desktop polish items (M3-0xx in P4, M2B-013a,
  M2B-015b/c/d, M3-019d), native mobile (M1B-001/005/006/007/010/011/008f, M3-015, M3-016),
  M6-004 Zed bridge (Zed runs `omp acp` directly), desktop signing in M6-005, M5B WASM
  plugins (omp extensions and Herdr mods cover this).
- **Changed:** M2B-020 real-device check becomes "Herdr phone app on your laptop's omp
  session, plus a push approval from the hub". Loadout renderers (M5-002..006) and
  conformance (M5-008a/b) do omp first. Workspace image (M0-008c) ships omp and `hc`.

## 6. New milestone M7 (rev 7 integration) and waves

| Item | What | Needs |
|---|---|---|
| M7-001 | omp harness row (`omp acp`), first in preference; discovery test | none (wave 0) |
| M7-002 | omp ACP conformance through `sm` with a real omp binary: initialize, session/new config options, resume, fork, steering, mapping goldens without a model | none (wave 0) |
| M7-003 | ADR 0002: rev 7 direction (this doc, decided) | D1–D5 |
| M7-004 | nsh spike: one inbox screen over `client-core`, TUI + web builds, live subscription | none (wave 0, spike branch) |
| M7-005 | herdr-core spike: `hc` in the container, a template that runs `sm`/omp, OSC 7501 status from `sm` TUI | none (wave 0, spike branch) |
| M7-006 | `@sprite-machine/omp-bridge` omp extension → local `sm` socket → TurnEvents; approvals from hub resolve in omp | D1, D2 |
| M7-007 | `sm setup`: install/check omp + Herdr omp integration; walk provider logins; `sm doctor` | D1, D5 |
| M7-008 | SPEC-007 + `sm connect`: raw byte stream over the tunnel so `hc machine add --via` works through the hub | D2, D4, hub deploy |
| M7-009 | nsh app MVP: inbox, approvals, machines; `sm ui` (TUI) and hub web page; retire `web/` | D3, M7-004 |
| M7-010 | Freeze `crates/client-gpui` on `gpui-final`; remove from `main` and CI | D2 |
| M7-011 | Workspace image with omp + `hc`; sandbox shows up as a Herdr machine | D2, P4 hub deploy |

**Waves.**
- **Wave 0 (now, reversible, branches only):** this plan, M7-001, M7-002, M7-004, M7-005.
- **Wave 1 (after D1–D5):** M7-003, M7-006, M7-007, M7-010.
- **Wave 2:** M7-008, M7-009, P4 continues once the hub is deployed.
- **Wave 3:** P4 sandboxes end to end (M7-011, M4-*), handoff.
- **Wave 4:** P5 fleet/A2A with omp Loadouts; P6 flows with the nsh graph view.

**Still waiting on Jacob regardless of direction:** Cloudflare hub Worker secrets
(M2-014a) for the first hub deploy (M2-015d); a model key in Cloudflare Secrets Store for
cloud sandboxes (M0-020); the GitHub OAuth app (M2-003d). Each costs nothing to set up;
running sandboxes costs Cloudflare Containers usage, priced before anything is started.

## 7. Risks

- **Herdr is young and moving** (herdr-core 0.1.x, app new). Our integration surface is
  small on purpose: `hc` CLI, JSON-RPC, templates, OSC 7501, `--via`. If Herdr stalls, the
  hub, runner and nsh screens still stand on their own.
- **Herdr's phone app shows terminals, not approval cards.** Structured approvals come
  from the hub (push + nsh page), so a phone without Herdr still works.
- **nsh is pre-1.0.** WebSocket support is confirmed: the M7-004 spike (`spikes/nsh/`) held a
  live thread subscription headless and in the terminal. API churn before 1.0 is the remaining risk.
- **omp needs Bun** on every machine and in the workspace image; `sm setup` says how to install
  it and installs nothing itself.
- **Two event sources for omp** (extension vs ACP) must produce the same TurnEvents; one
  golden test suite covers both.
