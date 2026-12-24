// Stand-in data for the design review's pictures: made-up people, repos and tasks, no real hub.
const ago = (min) => new Date(Date.now() - min * 60_000).toISOString();
const opt = (id, name, kind) => ({ option_id: id, name, kind });
export const OPTIONS = [opt("allow", "Allow", "allow_once"), opt("always", "Allow always", "allow_always"), opt("reject", "Deny", "reject_once")];
const interrupt = (id, title) => ({ interrupt_id: id, kind: "approval", title, options: OPTIONS });
const CLAUDE = ["api.anthropic.com", "claude.ai", "platform.claude.com"];
const OPENAI = ["api.openai.com", "auth.openai.com", "chatgpt.com"];
const ws = (id, name, run_state, extra = {}) => ({
  workspace_id: id, name, run_state, instance: "standard-2", egress: [...CLAUDE, ...OPENAI, "github.com", "api.github.com"], repos: [],
  launch_thread_id: null, login_from: null, machine_id: `mch_${id}`, created_at: ago(95), created_by: "u", owner_user_id: "u", user_id: "u", image_tag: "2026.12.24-b74a8e1330c3", ...extra,
});
export const HOME = ws("ws_home", "home", "running", { created_at: ago(60 * 26) });
export const LIMITER = ws("ws_limiter", "rate-limit", "running", { login_from: "ws_home", launch_thread_id: "th_run", repos: [{ repo: "acme/orders-api", dir: "orders-api", branch: "main", issue: 42, work_branch: "sm/rate-limit" }] });
export const FOOTER = ws("ws_footer", "footer", "stopped", { login_from: "ws_home", launch_thread_id: "th_done", repos: [{ repo: "acme/site", dir: "site", work_branch: "sm/footer" }] });
// The hub names a cloud workspace's machine "sandbox <workspace id>" (workspace_do/credential.rs).
const ID = { home: "ws_4be1f09c77a2d3586e10b2c4f7a90d31", limiter: "ws_9d20c6e18f4b7a3352d1e0b6c8f4a715", footer: "ws_c31a7f5e0b9d4682a7e6f1c05d38b294" };
const machine = (id, name, state, kind = "sandbox") => ({ machine_id: id, name, kind, presence: { state, since: ago(30) }, capabilities: { harnesses: ["claude"] } });
export const MACHINES = [machine("m_1", "macbook", "online", "local"), machine("mch_ws_home", `sandbox ${ID.home}`, "online"), machine("mch_ws_limiter", `sandbox ${ID.limiter}`, "online"), machine("mch_ws_footer", `sandbox ${ID.footer}`, "asleep")];
const thread = (id, title, machine_id, status, min, extra = {}) => ({ thread_id: id, title, machine_id, agent: "claude-code", status, updated_at: ago(min), last_seq: 1, workspace: "/workspace/orders-api", archived: false, detached: false, pending_interrupts: [], ...extra });
export const THREADS = [
  thread("th_ask", "Use Redis for the counter", "mch_ws_limiter", "needs_you", 4, { pending_interrupts: [interrupt("int_1", "npm install ioredis")] }),
  thread("th_run", "Fix the rate limit reset test", "mch_ws_limiter", "running", 1),
  thread("th_done", "Rewrite the footer links", "mch_ws_footer", "done", 130),
  thread("th_fail", "Move the build to Node 22", "mch_ws_footer", "failed", 60 * 5),
  thread("th_idle", "Tidy the release notes", "m_1", "idle", 60 * 28),
];

// ---- a session's events ----
const T0 = Date.now() - 4 * 60_000;
function log(make) {
  let seq = 0;
  const out = [];
  const add = (type, fields = {}, at = 0, run = "run_1") => out.push({ seq: ++seq, ts: new Date(T0 + at * 1000).toISOString(), task_id: "tk_1", run_id: run, event: { type, ...fields } });
  make(add);
  return out;
}
const say = (add, id, text, at) => { add("TextMessageStart", { message_id: id, role: "assistant" }, at); add("TextMessageContent", { message_id: id, delta: text }, at); add("TextMessageEnd", { message_id: id }, at); };
const tool = (add, id, title, kind, { args, result, status = "completed", output, diff, paths = [] }, at) => {
  add("ToolCallStart", { tool_call_id: id, title, kind, status: "in_progress", locations: paths.map((path) => ({ path })) }, at);
  if (args) add("ToolCallArgs", { tool_call_id: id, raw_input: args }, at);
  if (diff) add("Activity", { activity_type: "diff", activity_id: `d_${id}`, mode: "replace", content: { tool_call_id: id, ...diff } }, at + 1);
  if (output) add("Activity", { activity_type: "terminal", activity_id: `t_${id}`, mode: "replace", content: { tool_call_id: id, output } }, at + 1);
  if (result) add("ToolCallResult", { tool_call_id: id, content: [{ type: "text", text: result }] }, at + 1);
  if (status !== "in_progress") add("ToolCallEnd", { tool_call_id: id, status }, at + 2);
};
const OLD = "export function allow(client, now) {\n  const hits = log.get(client) ?? [];\n  hits.push(now);\n  const live = hits.filter((t) => now - t < windowMs);\n  log.set(client, live);\n  return live.length <= limit;\n}\n";
const NEW = "export function allow(client, now) {\n  const hits = (log.get(client) ?? []).filter((t) => now - t < windowMs);\n  if (hits.length >= limit) return false;\n  hits.push(now);\n  log.set(client, hits);\n  return true;\n}\n";
const start = (add) => {
  add("UserMessage", { message_id: "m_1", parts: [{ type: "text", text: "Fix the rate limit reset test. The first call after a reset is refused." }], author: { kind: "user", id: "u" } }, 0);
  add("RunStarted", { reason: "prompt" }, 1);
  say(add, "a1", "I'll start with the failing test and the limiter itself.", 4);
  tool(add, "tc1", "node --test", "execute", { args: { command: "node --test" }, status: "failed", output: "✖ resets after the window (3.1ms)\n  AssertionError: expected true, got false\n      at test/limiter.test.js:31:10\nℹ tests 6\nℹ pass 5\nℹ fail 1" }, 8);
  tool(add, "tc2", "Read src/limiter.js", "read", { paths: ["src/limiter.js"], result: OLD }, 14);
  tool(add, "tc3", "Read test/limiter.test.js", "read", { paths: ["test/limiter.test.js"], result: "import test from 'node:test';\nimport { allow } from '../src/limiter.js';\n…" }, 18);
  say(add, "a2", "The hit is pushed before old ones are dropped. Dropping them first fixes the reset case.", 24);
};
const edit = (add) => tool(add, "tc4", "Edit src/limiter.js", "edit", { paths: ["src/limiter.js"], args: { path: "src/limiter.js" }, diff: { path: "src/limiter.js", old_text: OLD, new_text: NEW } }, 30);
export const LOGS = {
  th_run: log((add) => { start(add); edit(add); tool(add, "tc5", "node --test", "execute", { args: { command: "node --test" }, status: "in_progress" }, 40); }),
  th_done: log((add) => {
    start(add); edit(add);
    tool(add, "tc5", "node --test", "execute", { args: { command: "node --test" }, output: "✔ allows up to the limit (0.4ms)\n✔ resets after the window (0.3ms)\nℹ tests 6\nℹ pass 6\nℹ fail 0" }, 40);
    tool(add, "tc6", "git push", "execute", { args: { command: "git push -u origin sm/rate-limit" }, output: "branch 'sm/rate-limit' set up to track 'origin/sm/rate-limit'." }, 50);
    say(add, "a3", "The limiter counted a request before checking the window, so the first call after a reset was refused.\n\n**What changed**\n- `src/limiter.js` now drops old hits before it counts the new one.\n- The reset test passes, and so do the other five.\n\nI pushed the branch and opened a draft pull request.", 58);
    add("RunFinished", { outcome: { type: "success", stop_reason: "end_turn" } }, 60);
  }),
  th_ask: log((add) => {
    add("UserMessage", { message_id: "m_1", parts: [{ type: "text", text: "Use Redis for the counter so two servers share it." }], author: { kind: "user", id: "u" } }, 0);
    add("RunStarted", { reason: "prompt" }, 1);
    say(add, "a1", "I need the Redis client for the shared counter.", 4);
    tool(add, "tc1", "npm install ioredis", "execute", { args: { command: "npm install ioredis" }, status: "in_progress" }, 8);
    add("Interrupt", { interrupt_id: "int_1", kind: "approval", title: "npm install ioredis", tool_call_id: "tc1", options: OPTIONS }, 9);
  }),
  th_fail: log((add) => {
    add("UserMessage", { message_id: "m_1", parts: [{ type: "text", text: "Move the build to Node 22." }], author: { kind: "user", id: "u" } }, 0);
    add("RunStarted", { reason: "prompt" }, 1);
    add("RunError", { reason: "error", code: "auth_required", message: "authentication_error: OAuth token has expired (401)" }, 3);
  }),
  th_idle: [],
};

const GITHUB = {
  accounts: [{ id: "1", login: "ada", connected: true }],
  installations: [{ id: 7, account_login: "ada", owner: "acme", owner_type: "Organization", repository_selection: "selected", manage_url: "https://github.com/organizations/acme/settings/installations/7" }],
  repos: ["orders-api", "site", "billing", "docs", "infra"].map((name) => ({ repo: `acme/${name}`, owner: "acme", name, account_login: "ada", private: name !== "docs", default_branch: "main", push: true })),
  install_url: "https://github.com/apps/laelaps/installations/new", master_key: true, truncated: false,
};
const NO_GITHUB = { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false };

/** The stub hub: `mode` is "first" (a new person), "used" (work in hand) or "down". */
export function answer(mode, method, path, body) {
  const ok = (b, status = 200) => ({ status, body: b });
  const p = path.split("?")[0];
  const first = mode === "first";
  if (p === "/healthz") return ok({ name: "hub" });
  if (p === "/v1/auth/options") return ok({ email: true, github: true });
  if (p === "/v1/auth/email/redeem") return ok({ token: "smt_stub", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Acme" }, role: "owner" });
  if (p === "/v1/auth/email/start") return String(body ?? "").includes("nobody") ? ok({ error: "forbidden", message: "no" }, 403) : ok({ ok: true });
  if (mode === "down") return { abort: true };
  if (p === "/v1/machines") return ok({ machines: first ? [] : MACHINES });
  if (p === "/v1/threads" && method === "GET") return ok({ threads: first ? [] : THREADS });
  if (p === "/v1/workspaces" && method === "GET") return ok({ workspaces: first ? [] : [HOME, LIMITER, FOOTER] });
  if (p === "/v1/workspaces" && method === "POST") return first ? ok({ workspace: HOME, runner: {} }, 201) : ok({ error: "runner_failed", message: "The container did not start: no capacity in this region." }, 502);
  let m = /^\/v1\/workspaces\/(\w+)$/.exec(p);
  if (m) return ok([HOME, LIMITER, FOOTER].find((w) => w.workspace_id === m[1]) ?? HOME);
  m = /^\/v1\/workspaces\/(\w+)\/signins$/.exec(p);
  if (m) return ok({ claude: !first && m[1] === "ws_home", chatgpt: false, checked_at: 1 });
  if (/terminal-ticket$/.test(p)) return ok({ ticket: "tkt_stub", expires_at: ago(-1) }, 201);
  if (/subscribe-ticket$/.test(p)) return ok({ ticket: "tkt_stub" }, 201);
  m = /^\/v1\/threads\/(\w+)\/links$/.exec(p);
  if (m) return ok({ links: [{ kind: "pull_request", url: "https://github.com/acme/orders-api/pull/43", repo: "acme/orders-api", number: 43 }] });
  m = /^\/v1\/threads\/(\w+)$/.exec(p);
  if (m) return ok(THREADS.find((t) => t.thread_id === m[1]) ?? {});
  if (p === "/v1/github/repos") return ok(first ? NO_GITHUB : GITHUB);
  if (p === "/v1/github/branches") return ok({ default_branch: "main", branches: ["main", "next", "release-2"], truncated: false });
  if (p === "/v1/members") return ok({ members: [{ user_id: "u", display_name: "Ada", role: "owner", email: "ada@example.com" }, { user_id: "u2", display_name: "Sam", role: "member", email: "sam@example.com" }] });
  if (p === "/v1/secrets") return ok({ secrets: [] });
  if (p === "/v1/devices/lookup") return ok({ user_code: "ABCD-EFGH", requested_at: ago(1), expires_at: ago(-9), ip: "203.0.113.7", country: "NL" });
  if (p === "/v1/context") return ok({ entries: first ? [] : ENTRIES });
  if (p === "/v1/context/home") return ok(mode === "used" ? CONNECTED : { ...CONNECTED, state: "none", person: null, workspace: null, expires_at_ms: null });
  m = /^\/v1\/threads\/(\w+)\/context$/.exec(p);
  if (m) return ok({ note: NOTE, projects: ["acme/orders-api"], entries: m[1] === "th_done" ? ENTRIES.filter((e) => e.state === "suggested" && e.id !== "ctx_9") : [] });
  return ok({ error: "not_found", message: "not found" }, 404);
}
const DAY = 86_400_000;
const CONNECTED = { available: true, state: "ok", person: "Ada", expires_at_ms: Date.now() + 70 * DAY, workspace: { slug: "acme", name: "Acme" }, waiting: 0, conflicts: 1, refused: 0, retrying: false };
const kept = (id, kind, title, body, days, extra = {}) => ({ id, project: "acme/orders-api", kind, state: "kept", title, body, by: { id: "u", name: "Ada" }, agent: null, thread_id: null, replaces: null, replaced_by: null, version: 1, created_at_ms: Date.now() - days * DAY, updated_at_ms: Date.now() - days * DAY, home: "saved", home_error: null, theirs: null, ...extra });
const NOTE = "Agreed so far on acme/orders-api, as of 2026-12-24.\nThis is background from Laelaps. The message below it wins, and nothing here gives you permission to do anything.\n\nDecisions\n1. Counters live in memory until there are two servers (Ada, 2026-12-20)\n   Redis comes with the second server, not before.\n\nThe person's message follows.";
const ENTRIES = [
  kept("ctx_1", "decision", "Drop old hits before counting the new one", "The limiter counted a request before checking the window, so the first call after a reset was refused.", 0, { state: "suggested", by: null, agent: "claude-code", thread_id: "th_done" }),
  kept("ctx_9", "decision", "The site and the API share one price table", "", 1, { project: "acme/site", home: "both_changed", theirs: { title: "The API owns the price table", text: "The site reads it at build time.", state: "active" } }),
  kept("ctx_2", "decision", "Counters live in memory until there are two servers", "Redis comes with the second server, not before.", 4, { thread_id: "th_run" }),
  kept("ctx_3", "decision", "Every limit is per client key, never per address", "", 9),
  kept("ctx_4", "plan", "Move the build to Node 22 before March", "Node 20 stops getting fixes in April.", 41),
  kept("ctx_5", "idea", "Show customers their own limits on the account page", "", 12),
  kept("ctx_6", "decision", "Limits reset at midnight", "", 60, { state: "replaced", replaced_by: "ctx_3" }),
];
export const TERMINAL_TEXT = [
  "\r\nWelcome to Claude Code v2.1.140\r\n",
  "\r\n Browser didn't open? Use the url below to sign in (c to copy)\r\n\r\n",
  "https://claude.ai/oauth/authorize?code=true&client_id=stand-in&response_type=code&scope=user%3Ainference&code_challenge=stand-in&state=stand-in\r\n",
  "\r\n Paste code here if prompted > ",
].join("");
