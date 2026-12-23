// Cloud workspaces' screens (M7-012a; docs/ux/standard.md §7 Workspaces) against a stub hub: the
// list, a workspace's page (state, Start, its pull request, the Claude Code programs), New
// workspace (the request it sends, the sign-in offered first, the queue on 429, the repo picker
// over the connected GitHub accounts' repos, M6-001c) and the
// terminal's ticket. The terminal's WebSocket is not stubbed: ui/tests/workspaces.test.ts checks
// what it shows and sends.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const CLAUDE = ["api.anthropic.com", "claude.ai", "platform.claude.com"];
const home = { workspace_id: "ws_home", name: "claude-home", run_state: "running", instance: "standard-2", egress: CLAUDE, repos: [], launch_thread_id: null, login_from: null };
const copy = {
  workspace_id: "ws_copy",
  name: "pricing",
  run_state: "stopped",
  instance: "standard-2",
  egress: [...CLAUDE, "github.com", "api.github.com"],
  repos: [{ repo: "acme/site", dir: "site", work_branch: "sm/pricing" }],
  launch_thread_id: "th_launch",
  login_from: "ws_home",
};
const made = { ...copy, workspace_id: "ws_new", name: "footer", run_state: "running", launch_thread_id: "th_new" };
const pr = { kind: "pull_request", url: "https://github.com/acme/site/pull/7", repo: "acme/site", number: 7 };

type Req = { method: string; url: string; body?: string | null };
type Stub = { status?: number; body?: unknown };
const network = (extra: Record<string, Stub> = {}): Record<string, Stub> => ({
  [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
  [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
  [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [copy, home] } },
  [`GET ${HUB}/v1/workspaces/ws_home`]: { body: home },
  [`GET ${HUB}/v1/workspaces/ws_copy`]: { body: copy },
  [`GET ${HUB}/v1/workspaces/ws_new`]: { body: made },
  [`GET ${HUB}/v1/threads/th_launch/links`]: { body: { links: [pr] } },
  [`GET ${HUB}/v1/threads/th_new/links`]: { body: { links: [] } },
  [`POST ${HUB}/v1/workspaces/ws_home/terminal-ticket`]: { status: 201, body: { ticket: "tkt_1", expires_at: "2026-12-22T00:01:00Z" } },
  // No GitHub account connected yet (M6-001c), and GitHub sign-in off here.
  [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
  [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false, github_off: "not_configured" } },
  ...extra,
});
const storage = { "sm.hub": HUB, "sm.session": SESSION };
const wide = (extra: Record<string, Stub> = {}) => ({ storage, network: network(extra), width: 1440, height: 900 });
const posts = (app: { requests(): unknown[] }, path: string) => (app.requests() as Req[]).filter((r) => r.method === "POST" && r.url === `${HUB}${path}`);

test("the list, and a stopped workspace's page: Start, its pull request, no sign-in until it runs", async () => {
  const app = await open("../App.tsx", wide());
  await app.press("id:workspaces-open");
  await app.waitFor("id:workspace-ws_home");
  expect(app.accessibility("id:workspace-state-ws_home")?.label).toBe("Running");
  expect(app.accessibility("id:workspace-state-ws_copy")?.label).toBe("Stopped");
  await app.press("id:workspace-ws_copy");
  await app.waitFor("id:workspace-page-ws_copy");
  await app.waitFor("id:workspace-start");
  await app.waitFor("text:Start the workspace to sign in to Claude Code here.");
  expect(app.shows("id:terminal-login")).toBe(false);
  await app.waitFor("id:workspace-open-task");
  await app.waitFor("id:workspace-pr-7");
  await app.waitUntil(() => app.texts().includes("claude-home"));
  await app.press("id:workspace-pr-7");
  await app.waitUntil(() => app.openedUrls().includes(pr.url));
});

test("a running workspace offers the sign-in programs; one opens the terminal with a ticket", async () => {
  const app = await open("../App.tsx", wide());
  await app.press("id:workspaces-open");
  await app.press("id:workspace-ws_home");
  await app.waitFor("id:terminal-login");
  await app.waitFor("id:terminal-setup-token");
  await app.waitFor("id:terminal-status");
  expect(app.shows("id:workspace-start")).toBe(false);
  await app.press("id:terminal-login");
  await app.waitFor("id:terminal-page-login");
  await app.waitUntil(() => posts(app, "/v1/workspaces/ws_home/terminal-ticket").length === 1);
  await app.waitFor("id:terminal-input");
  // The ticket goes in the socket's URL only, never on the screen.
  expect(app.texts().some((t) => t.includes("tkt_1"))).toBe(false);
});

test("New workspace sends the repos, the task and the sign-in, then opens the workspace", async () => {
  const created = { status: 201, body: { workspace: made, runner: {}, thread_id: "th_new", task_id: "tk_1" } };
  const app = await open("../App.tsx", wide({ [`POST ${HUB}/v1/workspaces`]: created }));
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitFor("id:workspace-name");
  // The sign-in the other workspaces copy is offered first.
  await app.waitUntil(() => app.accessibility("id:login-from-ws_home")?.selected === true);
  await app.type("id:workspace-name", "footer");
  await app.type("id:repo-1", "acme/site");
  await app.type("id:repo-branch-1", "main");
  await app.type("id:repo-issue-1", "42");
  await app.type("id:workspace-prompt", "Fix the footer");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  await app.waitFor("id:workspace-note");
  const sent = posts(app, "/v1/workspaces");
  expect(sent.length).toBe(1);
  expect(JSON.parse(sent[0].body ?? "{}")).toEqual({
    name: "footer",
    egress: ["@claude-code", "@openai"],
    repos: [{ repo: "acme/site", branch: "main", issue: 42 }],
    github: "github_app",
    task: { prompt: "Fix the footer" },
    login_from: "ws_home",
  });
});

test("a full account queues the workspace, and its page says its place", async () => {
  const waiting = { ...made, run_state: "queued", repos: [], launch_thread_id: null, login_from: null };
  const queued = { status: 429, body: { error: "queued", message: "the account's container limits are reached", position: 2, workspace: waiting } };
  const app = await open("../App.tsx", {
    storage,
    network: network({ [`POST ${HUB}/v1/workspaces`]: queued, [`GET ${HUB}/v1/workspaces/ws_new`]: { body: waiting } }),
  });
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitFor("id:workspace-name");
  await app.type("id:workspace-name", "footer");
  await app.press("id:login-from-none");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  await app.waitFor("text:Waiting for room under the account's limits: number 2 in line. Press Start to ask again later.");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({ name: "footer", egress: ["@claude-code", "@openai"] });
});

test("with no workspace yet, New workspace offers to make the sign-in home first", async () => {
  const homeMade = { ...home, workspace_id: "ws_new", name: "home" };
  const created = { status: 201, body: { workspace: homeMade, runner: {} } };
  const app = await open(
    "../App.tsx",
    wide({
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
      [`POST ${HUB}/v1/workspaces`]: created,
      [`GET ${HUB}/v1/workspaces/ws_new`]: { body: homeMade },
    }),
  );
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitFor("id:first-signin");
  await app.press("id:first-signin-make");
  await app.waitFor("id:workspace-page-ws_new");
  await app.waitFor("id:terminal-login");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({ name: "home", egress: ["@claude-code", "@openai"] });
});

test("with a workspace to copy a sign-in from, the first-run note stays away", async () => {
  const app = await open("../App.tsx", wide());
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitUntil(() => app.accessibility("id:login-from-ws_home")?.selected === true);
  expect(app.shows("id:first-signin")).toBe(false);
});

test("a repo that is not owner/name is refused before any request", async () => {
  const app = await open("../App.tsx", wide());
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.type("id:workspace-name", "footer");
  await app.type("id:repo-1", "not a repo");
  await app.press("id:workspace-create");
  await app.waitFor("id:new-workspace-message");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
});

// ---- the other agents (M4-009a) ---------------------------------------------------------------

const OPENAI = ["api.openai.com", "auth.openai.com", "chatgpt.com"];
const codexHome = { ...home, workspace_id: "ws_codex", name: "codex-home", egress: OPENAI, machine_id: "mch_ws_codex" };
const agentNetwork = (extra: Record<string, Stub> = {}) =>
  wide({
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [codexHome, copy, home] } },
    [`GET ${HUB}/v1/workspaces/ws_codex`]: { body: codexHome },
    [`POST ${HUB}/v1/workspaces/ws_codex/terminal-ticket`]: { status: 201, body: { ticket: "tkt_2", expires_at: "2026-12-22T00:01:00Z" } },
    ...extra,
  });

test("New workspace: the agent follows the sign-in until one is picked, and its hosts follow it", async () => {
  const created = { status: 201, body: { workspace: made, runner: {} } };
  const app = await open("../App.tsx", wide({ [`POST ${HUB}/v1/workspaces`]: created }));
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitFor("id:workspace-name");
  // With the sign-in the others copy, Claude Code; with none, the hub's default (oh-my-pi).
  await app.waitUntil(() => app.accessibility("id:workspace-agent-claude-code")?.selected === true);
  await app.press("id:login-from-none");
  await app.waitUntil(() => app.accessibility("id:workspace-agent-omp")?.selected === true);
  await app.press("id:workspace-agent-codex");
  await app.waitUntil(() => app.accessibility("id:workspace-agent-codex")?.selected === true);
  expect(app.accessibility("id:workspace-agent-omp")?.selected).toBe(false);
  await app.type("id:workspace-name", "codex-home");
  await app.type("id:workspace-prompt", "Add a test");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({
    name: "codex-home",
    egress: ["@openai"],
    task: { prompt: "Add a test", agent: "codex" },
  });
});

test("a workspace that reaches OpenAI offers Codex, oh-my-pi and Teumi sign-ins; one opens the terminal", async () => {
  const app = await open("../App.tsx", agentNetwork());
  await app.press("id:workspaces-open");
  await app.press("id:workspace-ws_codex");
  for (const program of ["codex-login", "codex-status", "omp-login", "teumi-login", "teumi-status"]) {
    await app.waitFor(`id:terminal-${program}`);
  }
  await app.press("id:terminal-codex-login");
  await app.waitFor("id:terminal-page-codex-login");
  await app.waitFor("text:Sign in to Codex");
  await app.waitUntil(() => posts(app, "/v1/workspaces/ws_codex/terminal-ticket").length === 1);
  expect(app.texts().some((t) => t.includes("tkt_2"))).toBe(false);
});

test("a workspace made for Claude Code says it cannot reach OpenAI's sign-in", async () => {
  const app = await open("../App.tsx", wide());
  await app.press("id:workspaces-open");
  await app.press("id:workspace-ws_home");
  await app.waitFor("id:terminal-login");
  await app.waitFor("text:This workspace cannot reach OpenAI's sign-in. Make one with Codex, oh-my-pi or Teumi as its agent.");
  expect(app.shows("id:terminal-codex-login")).toBe(false);
});

test("a new task here asks for the picked agent on the workspace's machine, and shows a refusal", async () => {
  const refused = { status: 403, body: { error: "forbidden", message: "only the workspace's owner may run tasks there" } };
  const app = await open("../App.tsx", agentNetwork({ [`POST ${HUB}/v1/threads`]: refused }));
  await app.press("id:workspaces-open");
  await app.press("id:workspace-ws_codex");
  await app.waitFor("id:workspace-new-task");
  // No Claude Code hosts here: oh-my-pi until another is picked.
  await app.waitUntil(() => app.accessibility("id:task-agent-omp")?.selected === true);
  await app.press("id:task-agent-teumi");
  await app.type("id:task-prompt", "Fix the build");
  await app.press("id:task-start");
  await app.waitUntil(() => posts(app, "/v1/threads").length === 1);
  expect(JSON.parse(posts(app, "/v1/threads")[0].body ?? "{}")).toEqual({
    machine_id: "mch_ws_codex",
    agent: "teumi",
    workspace: { path: "/workspace", spawn: "same_dir" },
    prompt: { parts: [{ type: "text", text: "Fix the build" }] },
  });
  await app.waitFor("text:The hub refused it (403): only the workspace's owner may run tasks there.");
  expect(app.shows("id:workspace-page-ws_codex")).toBe(true);
});

// ---- the repo picker (M6-001c) ----------------------------------------------------------------

const INSTALL = "https://github.com/apps/laelaps/installations/select_target";
const ACME_MANAGE = "https://github.com/organizations/acme/settings/installations/2";
const ghList = {
  accounts: [
    { id: "gha_1", login: "ann-personal", connected: true },
    { id: "gha_2", login: "ann-work", connected: true },
  ],
  installations: [
    { id: 1, account_login: "ann-personal", owner: "ann-personal", owner_type: "User", repository_selection: "all", manage_url: "https://github.com/settings/installations/1" },
    { id: 2, account_login: "ann-work", owner: "acme", owner_type: "Organization", repository_selection: "selected", manage_url: ACME_MANAGE },
  ],
  repos: [
    { repo: "acme/app", owner: "acme", name: "app", account_login: "ann-work", private: true, default_branch: "main", push: true },
    { repo: "acme/lib", owner: "acme", name: "lib", account_login: "ann-work", private: true, default_branch: "trunk", push: true },
    { repo: "ann-personal/dots", owner: "ann-personal", name: "dots", account_login: "ann-personal", private: true, default_branch: "main", push: true },
  ],
  install_url: INSTALL,
  master_key: true,
  truncated: false,
};
const pickerNetwork = (extra: Record<string, Stub> = {}) =>
  wide({
    [`GET ${HUB}/v1/github/repos`]: { body: ghList },
    [`GET ${HUB}/v1/github/branches?repo=acme%2Fapp`]: { body: { repo: "acme/app", account_login: "ann-work", default_branch: "main", branches: ["main", "dev", "release"], truncated: false } },
    ...extra,
  });

test("New workspace: a repo picked from the connected accounts' repos, then one of its branches", async () => {
  const created = { status: 201, body: { workspace: made, runner: {} } };
  const app = await open("../App.tsx", pickerNetwork({ [`POST ${HUB}/v1/workspaces`]: created }));
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitFor("id:github-account-ann-personal");
  await app.waitFor("id:github-account-ann-work");
  await app.type("id:workspace-name", "footer");
  await app.type("id:repo-1", "app");
  await app.waitFor("id:repo-option-1-acme-app");
  expect(app.shows("id:repo-option-1-acme-lib")).toBe(false);
  await app.press("id:repo-option-1-acme-app");
  // Whose it is and which account reaches it; the default branch chosen, the others offered.
  await app.waitFor("text:Private · via @ann-work");
  await app.waitUntil(() => app.accessibility("id:repo-branch-1-pick-main")?.selected === true);
  await app.press("id:repo-branch-1-pick-dev");
  await app.waitUntil(() => app.accessibility("id:repo-branch-1-pick-dev")?.selected === true);
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}").repos).toEqual([{ repo: "acme/app", branch: "dev" }]);
});

test("New workspace: install the app elsewhere, or add an org's repos, on GitHub", async () => {
  const app = await open("../App.tsx", pickerNetwork());
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitFor("id:github-install");
  await app.press("id:github-install");
  await app.waitUntil(() => app.openedUrls().includes(INSTALL));
  // acme's installation covers only some repos; ann-personal's covers all.
  await app.press("id:github-manage-acme");
  await app.waitUntil(() => app.openedUrls().includes(ACME_MANAGE));
  expect(app.shows("id:github-manage-ann-personal")).toBe(false);
});

test("New workspace with no GitHub account says to connect one, and where that works", async () => {
  const app = await open("../App.tsx", wide());
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitFor("text:Connect GitHub to choose from your repos, or type owner/name.");
  await app.waitFor("id:github-link-off");
  expect(app.shows("id:repo-options-1")).toBe(false);
});

test("a hub without the repo list still takes a typed repo", async () => {
  const created = { status: 201, body: { workspace: made, runner: {} } };
  const app = await open("../App.tsx", wide({ [`GET ${HUB}/v1/github/repos`]: { status: 404, body: { error: "not_found", message: "no route" } }, [`POST ${HUB}/v1/workspaces`]: created }));
  await app.press("id:workspaces-open");
  await app.press("id:workspace-new");
  await app.waitFor("text:This hub cannot list GitHub repos yet. Type owner/name.");
  await app.type("id:workspace-name", "footer");
  await app.type("id:repo-1", "acme/site");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}").repos).toEqual([{ repo: "acme/site" }]);
});
