# Ledger status

_Rewritten by `scripts/ledger-status.py` on every ledger commit._

done 387/459 (61 dropped) · in-flight M4-001c, M4-008b, M4-008c, M2-003g, UX-001, UX-002, UX-003, TALK-004, UX-005, M7-016, UX-004, UX-006, UX-006b, UX-006c, UX-006e, M4-001h, M0-011d, M1A-017c, M1A-017d, M4-014e, M7-017, M1A-018d, M7-018, M7-019, M4-014f, M7-020 · blocked 7 (human: M0-014, M0-020, M2B-020, M6-002, M2-003h, M7-005a) · attempts 179/400

Goal **cloud-only** (docs/goals/cloud-only.md): M4-002 ✓ → M1A-010 ✓ → M4-004 todo → M1A-010b ✓ → M4-003 ✓ → M6-001 ✓ → M6-001b ✓ → M1A-012 ✓ → M1A-011 todo → M4-008b review → M4-008c review → M4-007b ✓ → M7-012a ✓ → M4-009a ✓ → M4-009b ✓ → M4-009c ✓ → M7-012 todo

## Per phase

| Phase | Items | Done | In flight |
| ----- | ----- | ---- | --------- |
| P0 | 12 | 12 | 0 |
| P1 | 37 | 37 | 0 |
| P2 | 81 | 78 | 0 |
| P3 | 69 | 68 | 1 |
| P4 | 188 | 145 | 25 |
| P5 | 36 | 28 | 0 |
| P6 | 28 | 14 | 0 |
| P7 | 8 | 5 | 0 |

## P2 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M2B-006b | worker | rust | blocked | Confirm goose ACP invocation (goose acp) against a real goose binary; a real session/new per harness with logins |
| M2B-020 | human | rust | blocked | Real-device check: Herdr phone app on your laptop omp session, plus a push approval from the hub |
| M7-005a | human | rust | blocked | Run sm under a real Herdr (hc) on your Mac or Linux box: the sm template opens a pane, its status dot follows the agent |

## P3 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M2-003g | leader | rust | review | Email magic-link sign-in for one allowed address (SIGNIN_EMAIL) replaces GitHub sign-in, the browser device code and the sm rc sign-in links |

## P4 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M0-013 | leader | rust | todo | Sandbox spike: outbound-handler credential injection (api.anthropic.com, api.github.com), enableInternet false allowlist, denied-host log |
| M0-020 | human | rust | blocked | Add a model API key to Cloudflare Secrets Store |
| M1A-011 | worker | rust | todo | Previews on our hostnames via the Workspace DO + hub-signed URLs |
| M1A-017 | leader | rust | todo | E2E on the deployed preview env: claude-agent-acp in a sandbox with outbound-handler key injection, driven through the hub |
| M2-review | leader | rust | todo | M2 exit review |
| M4-001c | worker | rust | review | Image versions become startable without hand edits: deploy-workspace adds the recent images by digest, workspace-image dispatches it, scripts/register-image.sh registers from the Mac |
| M4-004 | worker | rust | todo | Credential injection: per-workspace hostname + path scoped keys from Secrets Store via the outbound handler |
| M4-005 | worker | rust | todo | Checkpoint timeline: list backups, restore, fork into a new sandbox, compare |
| M4-006 | worker | rust | todo | hub: exec/fs/terminal through the runner + Workspace DO terminals; previews |
| M4-007 | worker | rust | todo | Managed agent launch API |
| M4-008b | worker | rust | review | Sign in to Claude Code inside a cloud workspace (the user's own subscription; never seen by the hub) |
| M4-008c | worker | rust | review | Tasks run Claude Code on the owner's own sign-in; new workspaces copy it |
| M4-008 | worker | rust | todo | Auto-allow presets evaluated in the sidecar |
| M4-009 | worker | rust | todo | Reaper: retention, TTL archive (latest backup kept in R2, sandbox deleted), restore, budgets |
| M4-010 | leader | rust | todo | Exfiltration E2E against the outbound handler + threat model doc |
| M2B-016 | worker | rust | todo | Handoff: Continue in cloud (local → sandbox workspace) |
| M2B-017 | worker | rust | todo | Handoff: Pull to my computer (cloud → local) |
| M4-review | leader | rust | todo | M4 exit review |
| M2-003h | human | rust | blocked | Set the hub's SIGNIN_EMAIL secret and bring up hub.howlerops.com (email sign-in, M2-003g) |
| UX-001 | worker | client | review | UI rebuild phase 1: the standard's tokens, fonts and components, the two-pane shell and phone home, sign-in |
| UX-002 | worker | client | review | UI rebuild phase 2: session, approvals, machines, approve a computer, members, settings, keyboard |
| UX-003 | worker | client | review | UI rebuild phase 3: load and apply the UI profile (hub, cache, local folder), safe mode, reset |
| TALK-004 | worker | ops | review | The reader on Fly.io: asleep between talks, put live by one workflow |
| UX-005 | worker | client | review | UI mods on the local hosts: mods/<slot>/<name>.js in a QuickJS sandbox of their own (an nshm in ui/ext), five slots, local only |
| M7-011 | worker | rust | todo | Workspace image ships omp (Bun) and hc; a sandbox shows up as a Herdr machine via sm connect |
| M7-012 | worker | client | todo | nsh app: sandbox screens (checkpoint timeline, terminal, files, preview and lifecycle, credentials and egress allowlist); was M4-011a-e |
| M7-016 | worker | rust | review | hub: the UI profile ("make it yours", ux/standard.md §11): ui/schema JSON Schemas and defaults, the hub check (schemas, contrast floor, Needs you, secrets, 256 KB) and /v1/ui/profile routes |
| UX-004 | worker | rust | review | `sm ui init|check|push|pull|reset|path|login|logout`: the UI as plain files in ~/.config/sprite-machine/ui with an AGENTS.md (ux/standard.md §11, the CLI side of M7-016) |
| UX-006 | worker | client | review | Rename the product to Laelaps, stage 1: every user-facing name (app, sign-in mail, docs/ux, AGENTS.md, CLI text) plus a `laelaps` command beside `sm` |
| UX-006b | worker | rust | review | Rename to Laelaps, stage 2: laelaps.howlerops.com as an extra custom domain on the hub, and a Laelaps sending address |
| UX-006c | worker | rust | review | Rename to Laelaps, stage 3: the internal names a person meets (Keychain service, credential and session files, the UI folder, LAELAPS_UI_* variables, palette key, usage text), each with a migration |
| UX-006e | worker | client | review | The final Laelaps mark: the owner's sitting wolfhound sprite (16 × 16, 8 × 8, 6 × 2 badge) in the sidebar, on the sign-in card, as the web icons and as the terminal badge |
| M4-001h | worker | rust | in_progress | Existing workspaces move to the newest default image at their next start or wake |
| M0-011d | worker | rust | in_progress | A message to a woken workspace is never lost silently: the runner answers a message its session never read, an agent start that never answers times out, the workspace stays awake while a message is held, and the hold is traced |
| M1A-017c | worker | rust | in_progress | Photos and files reach the agent in a cloud workspace: the hub's own attachment links are fetched through hub.internal |
| M1A-017d | worker | rust | in_progress | A refused push is plain: GitHub's reason (a CI file in words), the task shown as Not pushed, and two agent messages not run together |
| M4-014e | worker | rust | in_progress | No questions, but a write to AGENTS.md or CLAUDE.md is the person's to allow, and an unapproved change stays out of the task's commit |
| M7-017 | worker | rust | in_progress | A test-model task: the whole cloud path (start, write, commit, draft PR, sleep, wake, delete) with no model, marked as a test |
| M1A-018d | worker | rust | in_progress | Teumi 0.1.20 in the image, and the AGENTS.md cases against a real Teumi playing a script |
| M7-018 | worker | ui | in_progress | A task's page always names its step, with a time limit for each and a way to try again |
| M7-019 | worker | ui | in_progress | The home's box starts a task by itself, with photos and files; the full form is a button away |
| M4-014f | worker | rust | in_progress | The credential check's off switch: on by default, the workspace creator can turn it off |
| M7-020 | worker | rust | in_progress | A task's workspace starts while its words are still typed |

## P5 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M1A-015 | worker | rust | todo | A2A TCK against the hub A2A edge under wrangler dev (pinned commit) |
| M1A-review | leader | rust | todo | M1a exit review |
| M5-007 | worker | rust | todo | MCP injection via session/new + outbound-handler auth + native fallback |
| M5-008a | worker | rust | todo | Conformance runner framework + claude |
| M5-008b | worker | rust | todo | Conformance: codex, opencode, pi, gemini, goose |
| M5-015 | worker | client | todo | Usage/cost dashboard (Cloudflare container usage + model spend) |
| M5-017 | worker | rust | todo | ACP v2 (draft) adapter behind feature flag |
| M7-013 | worker | client | todo | nsh app: Loadout picker/editor, saved prompts, harness matrix, onboarding (model key, BYO A2A), agents list; was M5-016, M3-003b, M3-012b |

## P6 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M0-014 | human | rust | blocked | Provide VPN test credentials |
| M0-015 | leader | rust | todo | Sandbox spike: Tailscale over DERP through the outbound handler; WireGuard via boringtun |
| M0-review | leader | rust | todo | M0 exit review |
| M5-010 | worker | rust | todo | netprofile: wireguard (boringtun) + SOCKS |
| M5-011 | worker | rust | todo | netprofile: tailnet + gateway profiles (per spike outcome) |
| M5-012 | worker | rust | todo | Cloudflare Tunnel + Access path (+ non-HTTP fallback gateway image) |
| M5-review | leader | rust | todo | M5 exit review |
| M5C-006b | worker | rust | todo | Flow DO runs run steps through the runner exec over the tunnel |
| M5C-008 | worker | rust | todo | Workspace strategies: shared, worktree-per-branch, sandbox-per-branch + merge step |
| M5C-009c | worker | rust | todo | Workspace container time of a flow run counts toward budget.usd |
| M5C-014 | worker | rust | todo | Built-in templates incl. ledger (leader/worker/review) |
| M5C-017 | worker | rust | todo | E2E: ledger template completes a toy goal with fixture agents |
| M5C-review | leader | rust | todo | M5c exit review |
| M7-014 | worker | client | todo | nsh app: flow run graph view, ledger board, flow editor and template gallery; was M5C-015/016 |

## P7 open items

| Item | Owner | Lane | Status | Title |
| ---- | ----- | ---- | ------ | ----- |
| M6-002 | human | rust | blocked | Provide a Cloudflare account-scoped deploy token for promotion |
| M6-003 | worker | rust | todo | Promote a workspace service to Cloudflare Workers/Containers via wrangler |
| M6-review | leader | rust | todo | M6 exit review |

## Waiting on the human

| Item | Phase | Needed |
| ---- | ----- | ------ |
| M0-014 | P6 | Add TS_AUTHKEY (ephemeral, pre-authorized Tailscale key) and WG_TEST_PEER (a WireGuard peer config with a public hostname endpoint) as environment secrets; restart the session. |
| M0-020 | P4 | Cloudflare dashboard → Secrets Store (account level) → create a store if there is none → Create secret: a name such as ANTHROPIC_API_KEY, the value = your model API key (e.g. Anthropic), scope Workers. Tell the leader only the secret name and the store id. Never paste the key into chat. The Workspace DO outbound handler injects it for api.anthropic.com (plan §4.3); it never enters a sandbox. |
| M2B-006b | P2 | On a machine with goose installed (github.com/block/goose releases), run `goose --version` and start `goose acp`, send one ACP initialize line ({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}) and paste the first reply line. The leader could not run a downloaded goose binary here (permission check). The other five harnesses answered initialize in M2B-006a; session/new with a real login is covered by the real-device check M2B-020. |
| M2B-020 | P2 | After the hub is deployed (M2-015d): install sm and omp on your laptop (`sm setup`), run `sm login` and approve it on your phone, run `sm rc` in a real repo and start omp in a Herdr pane. On your phone, open the session in the Herdr app and in the hub page, answer one approval from the push notification, close the laptop lid and reopen. Note any gaps. |
| M6-002 | P7 | Create a Cloudflare API token scoped to the promotion target account (it may be a different account from the hub's): Account → Workers Scripts Edit, Containers Edit (or "Cloudchamber"), Workers R2 Storage Edit and D1 Edit if the promoted service uses them; Zone → Workers Routes Edit only for a custom domain. Enter it in the app's org settings (stored encrypted, M2-002). Record its scopes (no secret) in docs/ops/deploy-tokens.md. Never paste it into chat. |
| M2-003h | P4 | After M2-003g is merged and deployed: from crates/hub run `wrangler secret put SIGNIN_EMAIL --env production` and type the address (never commit it). The deploy creates the Custom Domain hub.howlerops.com (howlerops.com must be a zone on the same Cloudflare account). Optionally set the repo variable HUB_URL to https://hub.howlerops.com. Open https://hub.howlerops.com, enter the address, follow the mailed link. The A2A Worker's old GitHub secrets/vars (GITHUB_CLIENT_SECRET, GITHUB_CLIENT_ID, BOOTSTRAP_OWNER_GITHUB_LOGIN) can be deleted. |
| M7-005a | P2 | Install Herdr (hc) on your Mac or Linux box, then follow spikes/herdr/README.md: add the sm template, open a pane, run a prompt and an approval in it, and watch the status dot. Note anything that looks wrong. |
