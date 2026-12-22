// Cloud workspaces' screens (M7-012a; docs/ux/standard.md §7 Workspaces) against a stub hub: the
// list, a workspace's page (state, Start, its pull request, the Claude Code programs), New
// workspace (the request it sends, the sign-in offered first, the queue on 429) and the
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
    egress: ["@claude-code"],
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
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({ name: "footer", egress: ["@claude-code"] });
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
