# Ledger status

_Rewritten by `scripts/ledger-status.py` on every ledger commit._

done 196/322 (57 dropped) · in-flight — · blocked 9 (human: M0-014, M0-020, M2B-020, M6-002, M2-003d, M7-005a) · attempts 179/400

## Per phase

| Phase | Items | Done | In flight |
| ----- | ----- | ---- | --------- |
| P0 | 12 | 12 | 0 |
| P1 | 37 | 37 | 0 |
| P2 | 81 | 74 | 0 |
| P3 | 68 | 68 | 0 |
| P4 | 65 | 4 | 0 |
| P5 | 30 | 0 | 0 |
| P6 | 24 | 0 | 0 |
| P7 | 5 | 1 | 0 |

## P2 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M0-009 | leader | rust | blocked | Sandbox spike: start/exec/stop on the deployed preview env; cold start + wake timings |
| M2B-006b | worker | rust | blocked | Confirm goose ACP invocation (goose acp) against a real goose binary; a real session/new per harness with logins |
| M2-014a | human | rust | todo | Set hub Worker secrets after the first deploy (MASTER_KEY, BOOTSTRAP_OWNER_TOKEN, VAPID_PRIVATE_KEY) + VAPID public key var |
| M2-015d | worker | rust | blocked | First real hub deploy: set Cloudflare secrets, HUB_URL, Worker secrets and production VAPID public key; run deploy-hub |
| M2B-020 | human | rust | blocked | Real-device check: Herdr phone app on your laptop omp session, plus a push approval from the hub |
| M7-008 | worker | rust | todo | SPEC-007 + sm connect: raw byte stream over the tunnel so `hc machine add <name> --via "sm connect <name>"` reaches a machine or sandbox through the hub |
| M7-005a | human | rust | blocked | Run sm under a real Herdr (hc) on your Mac or Linux box: the sm template opens a pane, its status dot follows the agent |

## P4 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M0-008c | worker | rust | todo | images/workspace: pinned workspace image (Dockerfile; toolchains, ACP adapters from a committed lockfile with integrity, `sm`), built in CI |
| M0-010 | leader | rust | todo | Sandbox spike: DirectoryBackup + restore into a new sandbox, snapshots (beta), 1 GB timings, restore after an image bump |
| M0-011 | leader | rust | todo | Sandbox spike: idle stop → backup → wake → restore; runner tunnel reconnect |
| M0-013 | leader | rust | todo | Sandbox spike: outbound-handler credential injection (api.anthropic.com, api.github.com), enableInternet false allowlist, denied-host log |
| M0-020 | human | rust | blocked | Add a model API key to Cloudflare Secrets Store |
| M1A-010 | worker | rust | todo | Workspace DO lifecycle: keep running during turns and pending approvals, idle → backup → stop, wake → restore → runner reattach |
| M1A-011 | worker | rust | todo | Previews on our hostnames via the Workspace DO + hub-signed URLs |
| M1A-012 | worker | rust | todo | Sandbox checkpoints: DirectoryBackup per turn + shadow-git commit; keep last K = 20; restore into the running sandbox |
| M1A-016 | worker | rust | todo | Deploy `sm --host sandbox`: the Workspace DO starts the image with the runner as entrypoint and a short-lived machine credential (env); the runner dials the hub tunnel |
| M1A-017 | leader | rust | todo | E2E on the deployed preview env: claude-agent-acp in a sandbox with outbound-handler key injection, driven through the hub |
| M2-002 | worker | rust | todo | hub: secrets via Secrets Store / Worker secrets + envelope encryption in D1 (org settings) |
| M2B-002a | worker | rust | todo | hub: scheduled sweep of expired queued commands and event_id/forwarded records (Cron Trigger -> Machine DO alarm) |
| M2-009a | worker | rust | todo | hub attachments: idempotency record in D1 (unique (org,user,key)) instead of R2; sweep of attachments never uploaded after 24 h |
| M2-008f | worker | rust | todo | hub: live test that a runner thread_open for a thread mapped to another org is nacked forbidden; thread_hosts rows removed with their org/machine |
| M2B-007c | worker | rust | todo | sm rc hygiene: control socket created under a 0700 dir (no umask window); delete an sm/<name> branch with no commits when its worktree is removed; -c restores the last session's worktree; no worktree left behind when the store fails to open |
| M2B-008c | leader | docs | todo | Spec decision: runner audit events reach the hub (trust granted/declined, dispatch refused) — a tunnel up frame or a TurnEvent |
| M2-008g | worker | rust | todo | hub privacy: redact secrets in stored prompt parts (tasks table, pending preview); the queued prompt/dispatch command keeps the raw prompt only until delivered |
| M1A-014b | worker | rust | todo | Attachments hardening: FilePolicy fields private (loopback only via the test-support constructor); FilePart sha256 from the hub checked by the runner end to end |
| M2-012 | worker | rust | todo | hub: retention via Cron Triggers, secret redaction before persistence, delete/export |
| M2-013 | worker | rust | todo | hub: Workers Logs / Analytics Engine metrics + rate limiting |
| M2-015a | worker | rust | todo | hub: Analytics Engine METRICS binding and data points (push failures, auth failures, rate limits) for docs/ops/alerts.md |
| M2-015b | worker | rust | todo | hub: Thread/Machine DO export to R2 for DR (docs/ops/dr.md) |
| M2-015c | worker | ts | todo | workers/workspace: env.production config + deploy workflow once the workspace image exists |
| M2-review | leader | rust | todo | M2 exit review |
| M2B-015a | worker | rust | todo | tunnel + hub: thread detach/close frame so a disconnected local session leaves the phone thread list |
| M3-006c | worker | client | todo | client-core: shared upload helper (Uploader/HttpUploader + checks) for desktop, CLI and web parity |
| M3-009b | worker | rust | todo | spec + ACP mapping: usage carries turn_tokens/total_tokens (input/output) and the mapping emits turn_cost |
| M3-009c | worker | client | todo | client-core: record usage at each task start so per-turn figures survive a batch replay (move UsageTracker logic) |
| M3-011b | worker | rust | todo | hub + client-core: workspace approval presets API (allow_always syncs to the hub) |
| M3-011e | worker | rust | todo | runner TUI: show the resolution time (InterruptView.resolved_at) on answered approvals |
| M4-001 | worker | rust | todo | Workspace image release pipeline: versioned tags, SBOM per version in R2, image versions in the hub |
| M4-002 | worker | rust | todo | hub: workspace create = Workspace DO start + egress allowlist + instance size + admission against account limits |
| M4-003 | worker | rust | todo | hub: workspace from GitHub repo/branch/issue |
| M4-004 | worker | rust | todo | Credential injection: per-workspace hostname + path scoped keys from Secrets Store via the outbound handler |
| M4-005 | worker | rust | todo | Checkpoint timeline: list backups, restore, fork into a new sandbox, compare |
| M4-006 | worker | rust | todo | hub: exec/fs/terminal through the runner + Workspace DO terminals; previews |
| M4-007 | worker | rust | todo | Managed agent launch API |
| M4-008 | worker | rust | todo | Auto-allow presets evaluated in the sidecar |
| M4-009 | worker | rust | todo | Reaper: retention, TTL archive (latest backup kept in R2, sandbox deleted), restore, budgets |
| M4-010 | leader | rust | todo | Exfiltration E2E against the outbound handler + threat model doc |
| M2B-016 | worker | rust | todo | Handoff: Continue in cloud (local → sandbox workspace) |
| M2B-017 | worker | rust | todo | Handoff: Pull to my computer (cloud → local) |
| M4-review | leader | rust | todo | M4 exit review |
| M2-011b | worker | rust | todo | Push follow-ups 2: drop the VAPID_PUBLIC_KEY placeholder from wrangler.toml (no key = 503 on the vapid route); a failed re-queue of a follow-up job never re-sends delivered subscriptions |
| M2B-005g | worker | rust | todo | runner: sm logout revokes the machine at the hub before wiping (DELETE /v1/devices/self with the stored credential; wipe anyway if the hub is unreachable and say an admin must revoke) |
| M2-010f | worker | rust | todo | hub: live test for the cron task-index reconcile (dev fixture drops a tasks row; /__scheduled; the thread is listed again) |
| M2-010g | worker | rust | todo | hub: page the task-index reconcile through all hosted threads (cursor or checked_at), so large orgs are fully visited |
| M3-017b | worker | rust | todo | cli e2e: one shared runner-side stack (acp-mock, bridge, tunnel) for tracer, app and attachments |
| M2B-014c | worker | rust | todo | hub tests: one shared live-test helper module (tunnel client, fake runner, fake push service) used by machine_do, notify and presence_notify |
| M2B-010c | worker | rust | todo | sm TUI: --permission-mode and harness flags; live tunnel state in the header; local author is the paired user |
| M3-017c | worker | rust | todo | client-core: send_prompt and upload_attachment helpers (POST prompts, POST /v1/attachments + PUT); e2e checks use them |
| M2B-010d | worker | rust | todo | tunnel: interrupt_answer_result survives a reconnect (the hub re-sends the stored verdict for a duplicate answer_id; no 10 s timeout in the TUI) |
| M2B-010e | worker | rust | todo | hub: a terminal answer is attributed to the paired user (resolved_by carries the user id, name "terminal") instead of local:<machine_id> |
| M2-003d | human | rust | blocked | Create the GitHub OAuth App for the hub and set its secrets |
| M2B-019b | worker | rust | todo | cli e2e rc renders the TUI screen (ratatui TestBackend via a runner::tui test driver) and types /rc by hand; covers the rest of M2B-010b |
| M2-008l | worker | rust | todo | hub: strip a ticket whose key is percent-encoded (%74icket=) before the Thread DO; decode keys before matching |
| M3-004b | worker | rust | todo | client-core: fetch_machines (GET /v1/machines) helper; the composer and the web page use it |
| M2B-019g | worker | rust | todo | runner: TunnelSink::thread_open takes the running task; tui/host.rs stops building the frame itself; cli e2e rc passes the session task |
| M7-009 | worker | client | todo | nsh app MVP: inbox, approvals, machines; `sm ui` in a Herdr pane and the hub web page; retire web/ |
| M7-011 | worker | rust | todo | Workspace image ships omp (Bun) and hc; a sandbox shows up as a Herdr machine via sm connect |
| M7-012 | worker | client | todo | nsh app: sandbox screens (checkpoint timeline, terminal, files, preview and lifecycle, credentials and egress allowlist); was M4-011a-e |

## P5 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M0-004 | leader | docs | todo | Decide A2A 1.0 type source for the A2A edge (crate vs codegen) |
| M0-005 | worker | rust | todo | protocol::a2a — A2A 1.0 types + 1.0 fixtures (edge only) |
| M0-007 | worker | rust | todo | protocol::agui — AG-UI 1.0 event types (edge only) |
| M1A-005a | worker | rust | todo | A2A edge OUT: Agent Card per fleet agent + SendMessage + GetTask (hub Worker routes) |
| M1A-005b | worker | rust | todo | A2A edge OUT: TurnEvent→A2A mapping + SendStreamingMessage + SubscribeToTask (SSE) |
| M1A-005c | worker | rust | todo | A2A edge OUT: ListTasks, CancelTask, extension negotiation |
| M1A-008 | worker | rust | todo | A2A edge OUT: push notification configs + webhook delivery via a Queue |
| M1A-015 | worker | rust | todo | A2A TCK against the hub A2A edge under wrangler dev (pinned commit) |
| M1A-review | leader | rust | todo | M1a exit review |
| M2-004 | worker | rust | todo | A2A edge IN: BYO agent registry with SSRF guard + card verification |
| M2-005 | worker | rust | todo | A2A edge IN: ingest A2A → TurnEvent with exact dedup + snapshot reconciliation |
| M2-006 | worker | rust | todo | A2A edge IN: push-webhook ingest via a Queue |
| M2-007 | worker | rust | todo | AG-UI edge adapter: TurnEvent→AG-UI (+ golden) and HTTP+SSE routes |
| M2B-018 | worker | rust | todo | Runner relays private BYO A2A agents through the tunnel |
| M2B-review | leader | rust | todo | M2b exit review |
| M5-001 | worker | rust | todo | loadout: schema, merge, JSON Schema export |
| M5-002 | worker | rust | todo | loadout render: claude |
| M5-003 | worker | rust | todo | loadout render: codex |
| M5-004 | worker | rust | todo | loadout render: opencode |
| M5-005 | worker | rust | todo | loadout render: pi |
| M5-006 | worker | rust | todo | loadout render: gemini + goose |
| M5-007 | worker | rust | todo | MCP injection via session/new + outbound-handler auth + native fallback |
| M5-008a | worker | rust | todo | Conformance runner framework + claude |
| M5-008b | worker | rust | todo | Conformance: codex, opencode, pi, gemini, goose |
| M5-013 | worker | rust | todo | E2E: third-party BYO A2A agent |
| M5-014 | worker | rust | todo | Delegation + Subagent events |
| M5-015 | worker | client | todo | Usage/cost dashboard (Cloudflare container usage + model spend) |
| M5-017 | worker | rust | todo | ACP v2 (draft) adapter behind feature flag |
| M5C-011 | worker | rust | todo | fleet-mcp: agent-initiated delegation tools |
| M7-013 | worker | client | todo | nsh app: Loadout picker/editor, saved prompts, harness matrix, onboarding (model key, BYO A2A), agents list; was M5-016, M3-003b, M3-012b |

## P6 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M0-014 | human | rust | blocked | Provide VPN test credentials |
| M0-015 | leader | rust | todo | Sandbox spike: Tailscale over DERP through the outbound handler; WireGuard via boringtun |
| M0-review | leader | rust | todo | M0 exit review |
| M5-009 | worker | rust | todo | netprofile: types, apply, public profile, denied-domain log |
| M5-010 | worker | rust | todo | netprofile: wireguard (boringtun) + SOCKS |
| M5-011 | worker | rust | todo | netprofile: tailnet + gateway profiles (per spike outcome) |
| M5-012 | worker | rust | todo | Cloudflare Tunnel + Access path (+ non-HTTP fallback gateway image) |
| M5-review | leader | rust | todo | M5 exit review |
| M5C-001 | worker | rust | todo | flow: YAML schema, CEL conditions, validation |
| M5C-002 | worker | rust | todo | flow engine core: Flow Durable Object with alarms |
| M5C-003 | worker | rust | todo | flow steps: agent (task on a local, managed or BYO agent) with structured output |
| M5C-004 | worker | rust | todo | flow steps: parallel / map with join modes and concurrency limit |
| M5C-005 | worker | rust | todo | flow steps: loop with until/while, max_iterations, no-progress detection |
| M5C-006 | worker | rust | todo | flow steps: run (workspace exec) + judge (verdict schema) |
| M5C-007 | worker | rust | todo | flow steps: human gate + action + subflow |
| M5C-008 | worker | rust | todo | Workspace strategies: shared, worktree-per-branch, sandbox-per-branch + merge step |
| M5C-009 | worker | rust | todo | Budgets and guardrails across a flow run |
| M5C-010 | worker | rust | todo | TurnEvent projection for flow runs (Step*, Subagent*, flow state) |
| M5C-012 | worker | rust | todo | Flows as A2A agents (per published flow card) |
| M5C-013 | worker | rust | todo | Triggers: manual, GitHub webhooks, Cron Triggers |
| M5C-014 | worker | rust | todo | Built-in templates incl. ledger (leader/worker/review) |
| M5C-017 | worker | rust | todo | E2E: ledger template completes a toy goal with fixture agents |
| M5C-review | leader | rust | todo | M5c exit review |
| M7-014 | worker | client | todo | nsh app: flow run graph view, ledger board, flow editor and template gallery; was M5C-015/016 |

## P7 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M6-001 | worker | rust | todo | GitHub PR flow via the outbound-handler GitHub credential |
| M6-002 | human | rust | blocked | Provide a Cloudflare account-scoped deploy token for promotion |
| M6-003 | worker | rust | todo | Promote a workspace service to Cloudflare Workers/Containers via wrangler |
| M6-review | leader | rust | todo | M6 exit review |

## Waiting on the human

| Item | Phase | Needed |
| ---- | ----- | ------ |
| M0-009 | P2 | Needs `wrangler deploy --env preview` of workers/workspace into the shared Cloudflare account; the session permission check refuses creating resources there (seen on M2-014). Allow the leader to run `wrangler deploy --env preview` in workers/workspace (and create/delete sm-spike-* sandboxes), or deploy it yourself and give the leader the Worker URL. |
| M0-014 | P6 | Add TS_AUTHKEY (ephemeral, pre-authorized Tailscale key) and WG_TEST_PEER (a WireGuard peer config with a public hostname endpoint) as environment secrets; restart the session. |
| M0-020 | P4 | Cloudflare dashboard → Secrets Store (account level) → create a store if there is none → Create secret: a name such as ANTHROPIC_API_KEY, the value = your model API key (e.g. Anthropic), scope Workers. Tell the leader only the secret name and the store id. Never paste the key into chat. The Workspace DO outbound handler injects it for api.anthropic.com (plan §4.3); it never enters a sandbox. |
| M2B-006b | P2 | On a machine with goose installed (github.com/block/goose releases), run `goose --version` and start `goose acp`, send one ACP initialize line ({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}) and paste the first reply line. The leader could not run a downloaded goose binary here (permission check). The other five harnesses answered initialize in M2B-006a; session/new with a real login is covered by the real-device check M2B-020. |
| M2-015d | P2 | In GitHub repo Settings > Secrets and variables > Actions add secrets CLOUDFLARE_API_TOKEN (token with Workers Scripts:Edit, D1:Edit, Workers R2 Storage:Edit, Queues:Edit) and CLOUDFLARE_ACCOUNT_ID, and variable HUB_URL (the hub origin, e.g. https://sm-hub-production.<subdomain>.workers.dev). Set Worker secrets with `wrangler secret put <NAME> --env production` from crates/hub (MASTER_KEY, BOOTSTRAP_OWNER_TOKEN, VAPID_PRIVATE_KEY, ATTACHMENT_SIGNING_KEY; see docs/ops/hub.md). Deploy sm-workspace first (M2-015c) or the WORKSPACE binding fails. Then run the deploy-hub workflow (Actions tab > deploy-hub > Run workflow). |
| M2B-020 | P2 | After the hub is deployed (M2-015d): install sm and omp on your laptop (`sm setup`), run `sm login` and approve it on your phone, run `sm rc` in a real repo and start omp in a Herdr pane. On your phone, open the session in the Herdr app and in the hub page, answer one approval from the push notification, close the laptop lid and reopen. Note any gaps. |
| M6-002 | P7 | Create a Cloudflare API token scoped to the promotion target account (it may be a different account from the hub's): Account → Workers Scripts Edit, Containers Edit (or "Cloudchamber"), Workers R2 Storage Edit and D1 Edit if the promoted service uses them; Zone → Workers Routes Edit only for a custom domain. Enter it in the app's org settings (stored encrypted, M2-002). Record its scopes (no secret) in docs/ops/deploy-tokens.md. Never paste it into chat. |
| M2-003d | P4 | github.com → Settings → Developer settings → OAuth Apps → New. Homepage = the hub URL, callback = <hub>/auth/github/callback. Then in crates/hub: `wrangler secret put GITHUB_CLIENT_SECRET`, add GITHUB_CLIENT_ID and HUB_PUBLIC_URL to the deployed environment vars, `wrangler d1 migrations apply DB`. Leave GITHUB_API_BASE unset. Needs M2-014 (Cloudflare resources) first. |
| M7-005a | P2 | Install Herdr (hc) on your Mac or Linux box, then follow spikes/herdr/README.md: add the sm template, open a pane, run a prompt and an approval in it, and watch the status dot. Note anything that looks wrong. |
