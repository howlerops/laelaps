// Cloud work's screens (docs/ux/standard.md §7) against a stub hub: the task copies and a copy's page
// (state, Wake, its pull request, the agents' own sign-ins), the first visit (Setup), New task (the
// request it sends, its lines, the sign-ins with the sign-in workspace made, started and its two
// steps opened and come back from, M7-012c; the queue on 429; the repo picker, M6-001c), a task
// started from the home's box with its files (M7-019), and the terminal's ticket. The terminal's WebSocket is not stubbed: ui/tests/workspaces.test.ts checks
// what it shows and sends.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const CLAUDE = ["api.anthropic.com", "claude.ai", "platform.claude.com"];
const home = { machine_id: "mch_ws_home", workspace_id: "ws_home", name: "claude-home", run_state: "running", instance: "standard-2", egress: CLAUDE, repos: [], launch_thread_id: null, login_from: null };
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
const homeMachine = { machine_id: "mch_ws_home", name: "sandbox ws_home", kind: "sandbox", presence: { state: "online", since: "2026-12-22T00:00:00Z" }, capabilities: { harnesses: ["teumi"] } };
const made = { ...copy, workspace_id: "ws_new", name: "footer", run_state: "running", launch_thread_id: "th_new" };
const pr = { kind: "pull_request", url: "https://github.com/acme/site/pull/7", repo: "acme/site", number: 7 };

type Req = { method: string; url: string; body?: string | null };
type Stub = { status?: number; body?: unknown };
const network = (extra: Record<string, Stub> = {}): Record<string, Stub> => ({
  [`GET ${HUB}/v1/machines`]: { body: { machines: [homeMachine] } },
  [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
  [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [copy, home] } },
  [`GET ${HUB}/v1/workspaces/ws_home`]: { body: home },
  [`GET ${HUB}/v1/workspaces/ws_copy`]: { body: copy },
  [`GET ${HUB}/v1/workspaces/ws_new`]: { body: made },
  [`GET ${HUB}/v1/threads/th_launch/links`]: { body: { links: [pr] } },
  [`GET ${HUB}/v1/threads/th_new/links`]: { body: { links: [] } },
  [`POST ${HUB}/v1/workspaces/ws_home/terminal-ticket`]: { status: 201, body: { ticket: "tkt_1", expires_at: "2026-12-22T00:01:00Z" } },
  // M7-012c: ws_home keeps the Claude sign-in (and no ChatGPT one); ws_copy keeps none.
  [`GET ${HUB}/v1/workspaces/ws_home/signins`]: { body: { claude: true, chatgpt: false, checked_at: 1 } },
  [`GET ${HUB}/v1/workspaces/ws_copy/signins`]: { body: { claude: false, chatgpt: false, checked_at: null } },
  [`GET ${HUB}/v1/workspaces/ws_new/signins`]: { body: { claude: false, chatgpt: false, checked_at: null } },
  // No GitHub account connected yet (M6-001c), and GitHub sign-in off here.
  [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
  [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false, github_off: "not_configured" } },
  ...extra,
});
const storage = { "sm.hub": HUB, "sm.session": SESSION };
const wide = (extra: Record<string, Stub | ((r: Req) => Stub)> = {}) => ({ storage, network: network(extra as Record<string, Stub>), width: 1440, height: 900 });
/** Nobody's copy names a repo: the box has none to start with. */
const noRepos = { [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [{ ...copy, repos: [] }, home] } } };
const phone = (extra: Record<string, Stub | ((r: Req) => Stub)> = {}) => ({ ...wide(extra), width: 390, height: 844 });
/** What a sign-in row says (M7-012c): "Claude: Connected", "ChatGPT: Not connected"… */
const signinState = (app: { accessibility(q: string): { label?: string | null } | null | undefined }, kind: string) => app.accessibility(`id:signin-${kind}-state`)?.label;
// Your computer, the copies behind it, and New task from the home's box (what is in it comes along).
type App = Awaited<ReturnType<typeof open>>;
const toComputer = async (app: App) => {
  await app.press("id:computer-open");
  await app.waitFor("id:computer-page");
};
const toCopies = async (app: App) => {
  await toComputer(app);
  await app.press("id:workspaces-open");
};
const toNewTask = async (app: App) => {
  await app.press("id:task-full");
  await app.waitFor("id:new-workspace-page");
};
/** The line of New task that holds an element: one is open at a time. */
const rowFor = (id: string) =>
  /^repo-(branch|issue)/.test(id) ? "row-branch-1" : /^(repo|github)-/.test(id) ? "row-repo-1" : /^workspace-agent/.test(id) ? "row-agent" : id === "workspace-name" ? "row-name" : "row-pays";
const reveal = async (app: App, id: string) => {
  if (!app.shows(`id:${id}`) && app.shows("id:new-workspace-page")) await app.press(`id:${rowFor(id)}`);
  await app.waitFor(`id:${id}`);
};
const typeIn = async (app: App, id: string, text: string) => {
  await reveal(app, id);
  await app.type(`id:${id}`, text);
};
const pressIn = async (app: App, id: string) => {
  await reveal(app, id);
  await app.press(`id:${id}`);
};
const signinSays = async (app: App, kind: string, line: string) => {
  await reveal(app, `signin-${kind}-state`);
  await app.waitUntil(() => signinState(app, kind) === line);
};
const posts = (app: { requests(): unknown[] }, path: string) => (app.requests() as Req[]).filter((r) => r.method === "POST" && r.url === `${HUB}${path}`);

test("a copy whose computer has been gone for days says since when, and which sites it may reach", async () => {
  const gone = { ...copy, workspace_id: "ws_gone", machine_id: "mch_ws_gone", name: "sorter", run_state: "running", egress: [...CLAUDE, "nsh.dev"], egress_downloads: ["registry.npmjs.org", "index.crates.io", "static.crates.io", "nsh.dev"], launch_thread_id: null };
  const since = new Date(Date.now() - 3 * 86_400_000).toISOString();
  const app = await open(
    "../App.tsx",
    wide({
      [`GET ${HUB}/v1/machines`]: { body: { machines: [homeMachine, { ...homeMachine, machine_id: "mch_ws_gone", name: "sandbox ws_gone", presence: { state: "offline", since } }] } },
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [gone, copy, home] } },
      [`GET ${HUB}/v1/workspaces/ws_gone`]: { body: gone },
    }),
  );
  await toComputer(app);
  await app.waitFor("text:None running");
  await app.press("id:workspaces-open");
  await app.waitUntil(() => app.accessibility("id:workspace-state-ws_gone")?.label === "Last seen 3d ago");
  await app.press("id:workspace-ws_gone");
  await app.waitFor("id:workspace-hosts-default");
  // Its own list stays as it is; a default that it names itself is not told twice.
  await app.waitFor(`text:${[...CLAUDE, "nsh.dev"].join(", ")}`);
  await app.waitFor("text:registry.npmjs.org, index.crates.io, static.crates.io (downloads only)");
});

test("the copies, and a sleeping one's page: Wake, its pull request, no sign-in until it runs", async () => {
  const app = await open("../App.tsx", wide());
  await toCopies(app);
  await app.waitFor("id:workspace-ws_home");
  expect(app.accessibility("id:workspace-state-ws_home")?.label).toBe("Running");
  expect(app.accessibility("id:workspace-state-ws_copy")?.label).toBe("Asleep");
  await app.press("id:workspace-ws_copy");
  await app.waitFor("id:workspace-page-ws_copy");
  await app.waitFor("id:workspace-start");
  await app.waitFor("text:Wake it to sign in to Claude Code here.");
  expect(app.shows("id:terminal-login")).toBe(false);
  await app.waitFor("id:workspace-open-task");
  await app.waitFor("id:workspace-pr-7");
  await app.waitUntil(() => app.texts().includes("claude-home"));
  await app.press("id:workspace-pr-7");
  await app.waitUntil(() => app.openedUrls().includes(pr.url));
});

test("a running workspace offers the sign-in programs; one opens the terminal with a ticket", async () => {
  const app = await open("../App.tsx", wide());
  await toCopies(app);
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

test("New task sends the repos, the task and the sign-in, then opens the task", async () => {
  const created = { status: 201, body: { workspace: made, runner: {}, thread_id: "th_new", task_id: "tk_1" } };
  const app = await open("../App.tsx", wide({ ...noRepos, [`POST ${HUB}/v1/workspaces`]: created }));
  await toNewTask(app);
    // The sign-in the other workspaces copy is used, and it holds the Claude sign-in; with one
  // place to take sign-ins from, there is no chooser.
  await signinSays(app, "claude", "Claude: Connected");
  expect(signinState(app, "chatgpt")).toBe("ChatGPT: Not connected");
  expect(app.accessibility("id:row-pays")?.label).toBe("Pays with: Your Claude plan");
  expect(app.accessibility("id:row-agent")?.label).toBe("Agent: Teumi");
  expect(app.shows("id:login-from")).toBe(false);
  await typeIn(app, "workspace-name", "footer");
  await typeIn(app, "repo-1", "acme/site");
  await typeIn(app, "repo-branch-1", "main");
  await typeIn(app, "repo-issue-1", "42");
  await app.type("id:workspace-prompt", "Fix the footer");
  await app.press("id:workspace-create");
  await app.waitFor("id:standing");
  // The next task starts from the same repo, branch and agent.
  expect(JSON.parse(app.storage()["laelaps.tasks.last"] ?? "{}")).toEqual({ repo: "acme/site", branch: "main", agent: "teumi", claudeKey: false });
  const sent = posts(app, "/v1/workspaces");
  expect(sent.length).toBe(1);
  expect(JSON.parse(sent[0].body ?? "{}")).toEqual({
    name: "footer",
    egress: ["@claude-code", "@openai"],
    repos: [{ repo: "acme/site", branch: "main", issue: 42 }],
    github: "github_app",
    // The agent shown is the agent sent.
    task: { prompt: "Fix the footer", agent: "teumi" },
    login_from: "ws_home",
  });
});

test("a full account queues the workspace, and its page says its place", async () => {
  const waiting = { ...made, run_state: "queued", repos: [], launch_thread_id: null, login_from: null };
  const queued = { status: 429, body: { error: "queued", message: "the account's container limits are reached", position: 2, workspace: waiting } };
  const app = await open("../App.tsx", {
    storage,
    network: network({ ...(noRepos as Record<string, Stub>), [`POST ${HUB}/v1/workspaces`]: queued, [`GET ${HUB}/v1/workspaces/ws_new`]: { body: waiting } }),
  });
  await toNewTask(app);
    await signinSays(app, "claude", "Claude: Connected");
  await typeIn(app, "workspace-name", "footer");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  await app.waitFor("text:Waiting for room under the account's limits: number 2 in line. Press Start to ask again later.");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({ name: "footer", egress: ["@claude-code", "@openai"], login_from: "ws_home" });
});

// ---- the sign-ins (M7-012c) --------------------------------------------------

const homeMade = { ...home, workspace_id: "ws_new", name: "home", egress: [...CLAUDE, "api.openai.com", "auth.openai.com", "chatgpt.com"], machine_id: "mch_ws_new" };
/** A hub with no workspace until `home` is made, whose Claude sign-in is there once `signedIn()`. */
const firstRun = (signedIn: () => boolean) => {
  let made = false;
  return {
    [`GET ${HUB}/v1/workspaces`]: () => ({ body: { workspaces: made ? [homeMade] : [] } }),
    [`POST ${HUB}/v1/workspaces`]: (r: Req) => {
      made = made || JSON.parse(r.body ?? "{}").name === "home";
      return { status: 201, body: { workspace: homeMade, runner: {} } };
    },
    [`GET ${HUB}/v1/workspaces/ws_new`]: { body: homeMade },
    [`GET ${HUB}/v1/workspaces/ws_new/signins`]: () => ({ body: { claude: signedIn(), chatgpt: false, checked_at: 2 } }),
    [`POST ${HUB}/v1/workspaces/ws_new/terminal-ticket`]: { status: 201, body: { ticket: "tkt_3", expires_at: "2026-12-23T00:01:00Z" } },
  };
};

for (const [size, at] of [["wide", wide], ["phone", phone]] as const) {
  test(`first visit (${size}): nothing is signed in, so the home is the steps; Claude's sign-in makes home, and the first task copies it`, async () => {
    let signedIn = false;
    const app = await open("../App.tsx", at(firstRun(() => signedIn)));
    await app.waitFor("id:setup-page");
    await app.waitFor("text:Set up your computer");
    expect(app.shows("id:home-prompt")).toBe(false);
    // Only the first step has its button.
    expect(app.shows("id:github-accounts")).toBe(false);
    await app.press("id:signin-claude-go");
    // home: no repos, no task, both presets; then its terminal on setup-token, with a ticket.
    await app.waitFor("id:terminal-page-setup-token");
    expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({ name: "home", egress: ["@claude-code", "@openai"] });
    await app.waitUntil(() => posts(app, "/v1/workspaces/ws_new/terminal-ticket").length === 1);
    // Two steps in words; what Claude Code prints is one press away.
    await app.waitFor("id:signin-steps");
    await app.waitFor("text:Open Claude and approve");
    await app.waitFor("text:Paste the code it shows");
    expect(app.shows("id:terminal-output")).toBe(false);
    await app.press("id:terminal-raw");
    await app.waitFor("id:terminal-output");
    await app.press("id:terminal-steps");
    await app.waitFor("id:signin-steps");
    // Signed in there; back comes to the steps, and GitHub's is next.
    signedIn = true;
    await app.press("id:back");
    await app.waitFor("id:setup-page");
    await app.waitFor("text:Claude connected.");
    await app.waitFor("id:github-accounts");
    await app.press("id:setup-done");
    // The home, with the box; its words go to New task, which copies home's sign-in.
    await app.type("id:home-prompt", "Fix the footer. It overlaps on phones.");
    await app.press("id:task-full");
    await app.waitFor("id:new-workspace-page");
    await typeIn(app, "repo-1", "acme/site");
    await app.waitUntil(() => app.accessibility("id:row-pays")?.label === "Pays with: Your Claude plan");
    await app.press("id:workspace-create");
    await app.waitUntil(() => posts(app, "/v1/workspaces").length === 2);
    expect(JSON.parse(posts(app, "/v1/workspaces")[1].body ?? "{}")).toEqual({
      name: "fix-the-footer",
      egress: ["@claude-code", "@openai"],
      repos: [{ repo: "acme/site" }],
      github: "github_app",
      task: { prompt: "Fix the footer. It overlaps on phones.", agent: "teumi" },
      login_from: "ws_new",
    });
  });
}

test("the first sign-in goes on through the list's next reads while the new computer wakes", async () => {
  // The home page is read again every 5 s; the computer takes longer than that to run.
  let asked = 0;
  const waking = { ...homeMade, run_state: "starting" };
  const awake = () => asked > 0 && Date.now() - asked > 6500;
  const app = await open(
    "../App.tsx",
    phone({
      ...firstRun(() => false),
      [`POST ${HUB}/v1/workspaces`]: () => {
        asked = Date.now();
        return { status: 201, body: { workspace: waking, runner: {} } };
      },
      [`GET ${HUB}/v1/workspaces`]: () => ({ body: { workspaces: asked ? [awake() ? homeMade : waking] : [] } }),
      [`GET ${HUB}/v1/workspaces/ws_new`]: () => ({ body: awake() ? homeMade : waking }),
      [`POST ${HUB}/v1/workspaces/ws_new/start`]: { status: 201, body: { workspace: waking, runner: {} } },
    }),
  );
  await app.press("id:signin-claude-go");
  await app.waitFor("text:Waking your computer…");
  await app.waitFor("id:terminal-page-setup-token", { timeout: 20000 });
  expect(posts(app, "/v1/workspaces").length).toBe(1);
});

test("the first visit can be skipped, and New task then asks for the sign-in in place", async () => {
  const app = await open("../App.tsx", phone(firstRun(() => false)));
  await app.press("id:setup-skip");
  await app.waitFor("id:home-prompt");
  expect(app.storage()["laelaps.setup"]).toBe("skipped");
  await toNewTask(app);
  await app.waitFor("text:Teumi needs your Claude or ChatGPT sign-in");
  await app.type("id:workspace-prompt", "Fix the footer");
  await typeIn(app, "repo-1", "acme/site");
  await app.press("id:agent-signin-go");
  await app.waitFor("id:terminal-page-setup-token");
  await app.press("id:back");
  // The form came back as it was.
  await app.waitFor("id:new-workspace-page");
  await app.waitFor("text:Claude sign-in didn't finish. Try again.");
  expect(app.accessibility("id:row-repo-1")?.label).toBe("Repo: acme/site");
});

// ---- the home's box starts the task itself (M7-019) ----
const started = { status: 201, body: { workspace: made, runner: {}, thread_id: "th_new", task_id: "tk_1" } };
const onSite = { "laelaps.tasks.last": JSON.stringify({ repo: "acme/site", branch: "main", agent: "teumi", claudeKey: false }) };
const png = { name: "photo.png", type: "image/png", data: new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) };
const part = { type: "file", name: "photo.png", mime_type: "image/png", size: 8, url: `${HUB}/v1/attachments/att_1/content?sig=x` };
const uploads = { [`POST ${HUB}/v1/attachments`]: { status: 201, body: { upload_url: `${HUB}/upload/att_1`, part } }, [`PUT ${HUB}/upload/att_1`]: { status: 200, body: {} } };
/** The home with its box set to acme/site, as after a task there. */
const boxOn = async (at: typeof phone, extra: Record<string, Stub | ((r: Req) => Stub)> = {}) => {
  const app = await open("../App.tsx", { ...at({ [`POST ${HUB}/v1/workspaces`]: started, ...extra }), storage: { ...storage, ...onSite } });
  await app.waitUntil(() => app.accessibility("id:task-options")?.label === "Repo: acme/site. Change");
  return app;
};
const sentBody = (app: App) => JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}");
const TASK = {
  name: "fix-the-footer",
  egress: ["@claude-code", "@openai"],
  repos: [{ repo: "acme/site", branch: "main" }],
  github: "github_app",
  task: { prompt: "Fix the footer", agent: "teumi" },
  login_from: "ws_home",
};
/** Picks answer a test only headless; in a browser the real dialog opens, and a terminal has none. */
const picks = (app: App) => {
  try {
    app.audio();
  } catch (error) {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return false;
    throw error;
  }
  app.onPick(() => [png]);
  return true;
};

for (const [size, at] of [["wide", wide], ["phone", phone]] as const) {
  test(`the home's Start starts the task and opens its page (${size}): no second screen`, async () => {
    const app = await boxOn(at);
    expect(app.accessibility("id:task-agent-chip")?.label).toBe("Agent: Teumi. Change");
    await app.type("id:home-prompt", "Fix the footer");
    await app.press("id:home-start");
    // The task's page at once, never New task.
    expect(app.shows("id:new-workspace-page")).toBe(false);
    await app.waitFor("id:standing");
    expect(posts(app, "/v1/workspaces").length).toBe(1);
    expect(sentBody(app)).toEqual(TASK);
  });
}

test("the same words a second time are a second task, with a name of its own", async () => {
  const first = { ...copy, workspace_id: "ws_first", name: "fix-the-footer" };
  const app = await boxOn(wide, { [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [home, first] } } });
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("id:standing");
  expect(sentBody(app)).toEqual({ ...TASK, name: "fix-the-footer-2" });
});

test("a photo picked in the box shows there and goes with the task", async () => {
  const app = await boxOn(phone, uploads);
  if (!picks(app)) return;
  await app.press("id:task-photo");
  await app.waitFor("label:photo.png: Ready");
  // Files need words: they say what to do, and name the task.
  await app.press("id:home-start");
  await app.waitFor("text:Write what you want done with it.");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("id:standing");
  expect(sentBody(app)).toEqual({ ...TASK, task: { ...TASK.task, files: [part] } });
  // The box is empty again for the next one.
  await app.press("id:back");
  await app.waitFor("id:home-prompt");
  expect(app.shows("id:attachment-photo.png")).toBe(false);
});

test("a file that did not upload stops the start, in the box, until it is taken off", async () => {
  const app = await boxOn(phone, { [`POST ${HUB}/v1/attachments`]: { status: 503, body: { error: "not_configured" } } });
  if (!picks(app)) return;
  await app.press("id:task-photo");
  await app.waitFor("label:photo.png: That didn't go through (503).");
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("text:photo.png didn't upload. Remove it or attach it again.");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
  await app.press("id:unattach-photo.png");
  await app.press("id:home-start");
  await app.waitFor("id:standing");
  expect(sentBody(app)).toEqual(TASK);
});

test("the box's repo and agent change in place", async () => {
  const app = await boxOn(phone, {
    [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [{ repo: "acme/api", owner: "acme", name: "api", account_login: "ada", private: true, default_branch: "trunk", push: true }], install_url: null, master_key: true, truncated: false } },
    [`GET ${HUB}/v1/workspaces/ws_home/signins`]: { body: { claude: true, chatgpt: true, checked_at: 1 } },
  });
  await app.press("id:task-options");
  await app.waitFor("id:task-repo-acme-api");
  await app.press("id:task-repo-acme-api");
  await app.waitUntil(() => app.accessibility("id:task-options")?.label === "Repo: acme/api. Change");
  await app.press("id:task-agent-chip");
  await app.waitFor("id:task-agent-pick-codex");
  await app.press("id:task-agent-pick-codex");
  await app.waitUntil(() => app.accessibility("id:task-agent-chip")?.label === "Agent: Codex. Change");
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("id:standing");
  expect(sentBody(app)).toEqual({ ...TASK, repos: [{ repo: "acme/api", branch: "trunk" }], task: { prompt: "Fix the footer", agent: "codex" } });
});

test("with No repo picked, the box starts a task without one", async () => {
  const app = await open("../App.tsx", phone({ [`POST ${HUB}/v1/workspaces`]: started }));
  await app.press("id:task-options");
  await app.waitFor("id:task-repo-none");
  await app.press("id:task-repo-none");
  await app.waitUntil(() => app.accessibility("id:task-options")?.label === "Repo: none. Change");
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("id:standing");
  const { repos: _repos, github: _github, ...bare } = TASK;
  expect(sentBody(app)).toEqual(bare);
});

test("the full form opens with what is in the box, and going back keeps it", async () => {
  const app = await boxOn(phone, uploads);
  const picking = picks(app);
  if (picking) {
    await app.press("id:task-photo");
    await app.waitFor("label:photo.png: Ready");
  }
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:task-full");
  await app.waitFor("id:new-workspace-page");
  await app.waitFor("text:Fix the footer");
  expect(app.accessibility("id:row-repo-1")?.label).toBe("Repo: acme/site");
  expect(app.accessibility("id:row-agent")?.label).toBe("Agent: Teumi");
  if (picking) expect(app.shows("label:photo.png: Ready")).toBe(true);
  await pressIn(app, "workspace-agent-claude-code");
  await app.press("id:back");
  await app.waitFor("id:home-prompt");
  await app.waitUntil(() => app.accessibility("id:task-agent-chip")?.label === "Agent: Claude Code. Change");
  if (picking) expect(app.shows("label:photo.png: Ready")).toBe(true);
  await app.press("id:home-start");
  await app.waitFor("id:standing");
  expect(sentBody(app)).toEqual({ ...TASK, task: { prompt: "Fix the footer", agent: "claude-code", ...(picking ? { files: [part] } : {}) } });
});

test("with no repo known, the task's own page asks which, and a press goes on", async () => {
  const known = { body: { accounts: [], installations: [], repos: ["app", "api"].map((name) => ({ repo: `acme/${name}`, owner: "acme", name, account_login: "ada", private: true, default_branch: "main", push: true })), install_url: null, master_key: true, truncated: false } };
  const app = await open("../App.tsx", phone({ ...noRepos, [`GET ${HUB}/v1/github/repos`]: known, [`POST ${HUB}/v1/workspaces`]: started }));
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("text:Which repo is this about?");
  expect(app.shows("id:new-workspace-page")).toBe(false);
  await app.waitFor("text:Fix the footer");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
  await app.press("id:starting-repo-acme-api");
  await app.waitFor("id:standing");
  expect(sentBody(app)).toEqual({ ...TASK, repos: [{ repo: "acme/api", branch: "main" }] });
});

test("the words can be changed while the page asks, and nothing was sent", async () => {
  const app = await open("../App.tsx", phone(noRepos));
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("id:starting-repo");
  await app.press("id:starting-change");
  await app.waitFor("id:home-prompt");
  expect(app.value("id:home-prompt")).toBe("Fix the footer");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
});

test("a task left while it asks something is not started later, and its words are in the box", async () => {
  const app = await open("../App.tsx", wide({ ...noRepos, [`POST ${HUB}/v1/workspaces`]: { status: 201, body: { workspace: made, thread_id: "th_new" } } }));
  await app.waitFor("id:home-prompt");
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("id:starting-repo");
  await app.press("id:computer-open");
  await app.waitFor("id:computer-page");
  await app.press("id:new-task");
  await app.waitFor("id:home-prompt");
  expect(app.value("id:home-prompt")).toBe("Fix the footer");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
});

test("on a device with no task yet, the box has the repo of the newest one", async () => {
  const older = { ...copy, workspace_id: "ws_old", repos: [{ repo: "acme/old" }], created_at: "2026-12-01T00:00:00Z" };
  const newer = { ...copy, created_at: "2026-12-20T00:00:00Z" };
  const app = await open("../App.tsx", phone({ [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [older, newer, home] } } }));
  await app.waitUntil(() => app.accessibility("id:task-options")?.label === "Repo: acme/site. Change");
});

test("a sign-in that is missing is asked for on the task's page, and the same task goes on after it", async () => {
  // home holds Claude's sign-in only, and the last task here ran Codex.
  let there = false;
  const last = JSON.stringify({ repo: "acme/site", branch: "main", agent: "codex", claudeKey: false });
  const reaches = { ...home, egress: [...CLAUDE, "api.openai.com", "auth.openai.com", "chatgpt.com"] };
  const app = await open("../App.tsx", {
    ...phone({
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [reaches] } },
      [`GET ${HUB}/v1/workspaces/ws_home/signins`]: () => ({ body: { claude: true, chatgpt: there, checked_at: 1 } }),
      [`POST ${HUB}/v1/workspaces`]: started,
    }),
    storage: { ...storage, "laelaps.tasks.last": last },
  });
  await app.waitFor("text:Codex needs your ChatGPT sign-in. You're asked for it when you start.");
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("id:starting-signin-go");
  await app.waitFor("text:Fix the footer");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
  await app.press("id:starting-signin-go");
  await app.waitFor("id:terminal-page-codex-login");
  there = true;
  await app.press("id:back");
  await app.waitFor("id:standing");
  expect(posts(app, "/v1/workspaces").length).toBe(1);
  expect(sentBody(app)).toEqual({ ...TASK, task: { prompt: "Fix the footer", agent: "codex" } });
});

test("a start from the box that is refused comes back to it, with the words and why", async () => {
  const app = await boxOn(phone, { [`POST ${HUB}/v1/workspaces`]: { status: 400, body: { error: "invalid_request", message: "the repo acme/site is not one this account can reach" } } });
  await app.type("id:home-prompt", "Fix the footer");
  await app.press("id:home-start");
  await app.waitFor("id:task-problem");
  expect(app.value("id:home-prompt")).toBe("Fix the footer");
  expect(app.accessibility("id:task-options")?.label).toBe("Repo: acme/site. Change");
});

test("New task is the box, ready to type in, and never a form", async () => {
  const app = await open("../App.tsx", wide());
  await app.press("id:computer-open");
  await app.waitFor("id:computer-page");
  await app.press("id:new-task");
  await app.waitFor("id:home-prompt");
  expect(app.shows("id:new-workspace-page")).toBe(false);
});

test("a slash command after other words gets a one-line hint; one at the start does not", async () => {
  const app = await open("../App.tsx", phone());
  await toNewTask(app);
  await app.type("id:workspace-prompt", "Just do a simple /init");
  await app.waitFor("text:Commands like /init only run when the task starts with them.");
  await app.type("id:workspace-prompt", "/init");
  await app.waitUntil(() => !app.shows("id:command-hint"));
});

test("a refused start comes back to the form as it was, with why", async () => {
  const refused = { status: 400, body: { error: "invalid_request", message: "the repo acme/site is not one this account can reach" } };
  const app = await open("../App.tsx", phone({ ...noRepos, [`POST ${HUB}/v1/workspaces`]: refused }));
  await toNewTask(app);
  await signinSays(app, "claude", "Claude: Connected");
  await typeIn(app, "repo-1", "acme/site");
  await app.type("id:workspace-prompt", "Fix the footer");
  await app.press("id:workspace-create");
  await app.waitFor("id:new-workspace-message");
  expect(app.shows("id:new-workspace-page")).toBe(true);
  expect(app.accessibility("id:row-repo-1")?.label).toBe("Repo: acme/site");
  await app.waitFor("text:Fix the footer");
  expect(posts(app, "/v1/workspaces").length).toBe(1);
});

test("Your computer: its sign-ins, the copies and the person's own computers", async () => {
  const app = await open("../App.tsx", phone());
  await app.waitUntil(() => app.accessibility("id:computer-open")?.label === "Your computer. Running. Signed in to Claude");
  await toComputer(app);
  await signinSays(app, "claude", "Claude: Connected");
  await app.waitFor("text:1 task copy");
  await app.waitFor("id:computer-details");
  await app.waitFor("id:computer-add");
  await app.press("id:back");
  await app.waitFor("id:home-prompt");
});

// ---- full copies (M4-013a) ---------------------------------------------------

const copied = { status: 201, body: { workspace: { ...made, fork_from: "ws_copy" }, runner: { forked: { dirs: 2 } }, thread_id: "th_new", task_id: "tk_1" } };

test("a new task from a copy: its files come along, with its repos and the sign-ins from Your computer", async () => {
  const app = await open("../App.tsx", phone({ [`POST ${HUB}/v1/workspaces`]: copied }));
  await app.waitFor("id:computer-open");
  await toCopies(app);
  await app.press("id:workspace-ws_copy");
  await app.waitFor("id:workspace-copy");
  await app.press("id:workspace-copy");
  await app.waitFor("id:new-workspace-page");
  expect(app.accessibility("id:row-copy")?.label).toBe("Copy of: pricing");
  // Its repo comes with the files, so there is nothing to choose.
  expect(app.accessibility("id:copy-repo-1")?.label).toBe("Repo: acme/site");
  expect(app.shows("id:row-repo-1")).toBe(false);
  expect(app.shows("id:repo-add")).toBe(false);
  await app.waitUntil(() => app.accessibility("id:row-pays")?.label === "Pays with: Your Claude plan");
  // The words would name it like the copy it comes from: its branch must be its own.
  await app.type("id:workspace-prompt", "Pricing");
  await app.press("id:workspace-create");
  await app.waitFor("id:standing");
  const sent = posts(app, "/v1/workspaces");
  expect(sent.length).toBe(1);
  expect(JSON.parse(sent[0].body ?? "{}")).toEqual({
    name: "pricing-2",
    egress: ["@claude-code", "@openai"],
    repos: [{ repo: "acme/site" }],
    github: "github_app",
    task: { prompt: "Pricing", agent: "teumi" },
    login_from: "ws_home",
    fork_from: "ws_copy",
  });
});

test("a copy whose files are gone says so, and Start clean instead goes on without them", async () => {
  let refused = false;
  const refusal = { status: 409, body: { error: "invalid_state", message: "cannot copy the workspace's files: the workspace to fork is stopped, and its files went with its container: start it first" } };
  const app = await open(
    "../App.tsx",
    wide({
      [`POST ${HUB}/v1/workspaces`]: () => {
        const first = !refused;
        refused = true;
        return first ? refusal : copied;
      },
    }),
  );
  await toCopies(app);
  await app.press("id:workspace-ws_copy");
  await app.waitFor("id:workspace-copy");
  await app.press("id:workspace-copy");
  await app.waitFor("id:new-workspace-page");
  await app.waitUntil(() => app.accessibility("id:row-pays")?.label === "Pays with: Your Claude plan");
  await app.type("id:workspace-prompt", "Fix the footer");
  await app.press("id:workspace-create");
  await app.waitFor("text:Couldn't copy pricing's files. If it was stopped, they are gone: open Copy of and start clean instead.");
  await app.press("id:row-copy");
  await app.waitFor("id:copy-clean");
  await app.press("id:copy-clean");
  await app.waitFor("id:row-repo-1");
  expect(app.accessibility("id:row-repo-1")?.label).toBe("Repo: acme/site");
  expect(app.shows("id:row-copy")).toBe(false);
  await app.press("id:workspace-create");
  await app.waitFor("id:standing");
  expect(JSON.parse(posts(app, "/v1/workspaces")[1].body ?? "{}").fork_from).toBe(undefined);
});

test("Your computer: a task with everything on it keeps the choice of repo", async () => {
  const app = await open("../App.tsx", phone({ [`POST ${HUB}/v1/workspaces`]: copied }));
  await app.waitFor("id:computer-open");
  await toComputer(app);
  await app.waitFor("id:computer-copy");
  await app.press("id:computer-copy");
  await app.waitFor("id:new-workspace-page");
  expect(app.accessibility("id:row-copy")?.label).toBe("Copy of: Your computer");
  await typeIn(app, "repo-1", "acme/site");
  await app.waitUntil(() => app.accessibility("id:row-pays")?.label === "Pays with: Your Claude plan");
  await app.type("id:workspace-prompt", "Fix the footer");
  await app.press("id:workspace-create");
  await app.waitFor("id:standing");
  const body = JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}");
  expect([body.fork_from, body.login_from]).toEqual(["ws_home", "ws_home"]);
  expect(body.repos).toEqual([{ repo: "acme/site" }]);
});

test("a task's own menu starts another from where it stands, with its agent", async () => {
  const at = { ...copy, machine_id: "mch_copy" };
  const task = { thread_id: "th_launch", title: "Pricing page", machine_id: "mch_copy", status: "finished", agent: "codex", updated_at: "2026-12-24T00:00:00Z" };
  const app = await open(
    "../App.tsx",
    wide({
      [`GET ${HUB}/v1/threads`]: { body: { threads: [task] } },
      [`GET ${HUB}/v1/threads/th_launch`]: { body: { ...task, events: [] } },
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [at, home] } },
    }),
  );
  await app.waitFor("id:session-th_launch");
  await app.press("id:session-th_launch");
  await app.waitFor("id:session-more");
  await app.press("id:session-more");
  await app.waitFor("id:session-copy");
  await app.press("id:session-copy");
  await app.waitFor("id:new-workspace-page");
  expect(app.accessibility("id:row-copy")?.label).toBe("Copy of: pricing");
  expect(app.accessibility("id:row-agent")?.label).toBe("Agent: Codex");
});

test("the first visit on a phone still reaches Settings", async () => {
  const app = await open("../App.tsx", phone(firstRun(() => false)));
  await app.waitFor("id:setup-page");
  await app.press("id:settings");
  await app.waitFor("text:Settings");
  await app.press("id:back");
  await app.waitFor("id:setup-page");
});

test("back from a sign-in that did not finish says so, and offers it again", async () => {
  const app = await open("../App.tsx", { ...wide(firstRun(() => false)), storage: { ...storage, "laelaps.setup": "skipped" } });
  await toNewTask(app);
  await pressIn(app, "workspace-agent-claude-code");
  await signinSays(app, "claude", "Claude: Not connected");
  await pressIn(app, "signin-claude-go");
  await app.waitFor("id:terminal-page-setup-token");
  await app.press("id:back");
  await app.waitFor("id:new-workspace-page");
  await app.waitFor("text:Claude sign-in didn't finish. Try again.");
  await signinSays(app, "claude", "Claude: Not connected");
  expect(app.shows("id:signin-claude-go")).toBe(true);
  // A task for Claude Code is not sent without the sign-in.
  await typeIn(app, "workspace-name", "footer");
  await app.type("id:workspace-prompt", "Fix the footer");
  await app.press("id:workspace-create");
  await app.waitFor("text:Claude Code needs your Claude sign-in first: press Sign in to Claude.");
  expect(posts(app, "/v1/workspaces").length).toBe(1);
});

test("an existing home that is stopped is started, then Sign in with ChatGPT opens codex-login there", async () => {
  const stopped = { ...homeMade, workspace_id: "ws_h", name: "home", run_state: "stopped" };
  const app = await open(
    "../App.tsx",
    wide({
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [stopped] } },
      [`GET ${HUB}/v1/workspaces/ws_h`]: { body: { ...stopped, run_state: "running" } },
      [`GET ${HUB}/v1/workspaces/ws_h/signins`]: { body: { claude: true, chatgpt: false, checked_at: null } },
      [`POST ${HUB}/v1/workspaces/ws_h/start`]: { status: 201, body: { workspace: { ...stopped, run_state: "running" }, runner: {} } },
      [`POST ${HUB}/v1/workspaces/ws_h/terminal-ticket`]: { status: 201, body: { ticket: "tkt_4", expires_at: "2026-12-23T00:01:00Z" } },
    }),
  );
  await toNewTask(app);
  await signinSays(app, "claude", "Claude: Connected");
  expect(signinState(app, "chatgpt")).toBe("ChatGPT: Not connected");
  await pressIn(app, "signin-chatgpt-go");
  await app.waitFor("id:terminal-page-codex-login");
  await app.waitFor("text:Sign in with ChatGPT");
  expect(posts(app, "/v1/workspaces/ws_h/start").length).toBe(1);
  // Nothing new was made.
  expect(posts(app, "/v1/workspaces").length).toBe(0);
  await app.waitUntil(() => posts(app, "/v1/workspaces/ws_h/terminal-ticket").length === 1);
});

test("a home that cannot reach Claude's sign-in is left alone: Sign in to Claude makes home-2", async () => {
  const openaiHome = { ...home, workspace_id: "ws_oa", name: "home", egress: ["api.openai.com", "auth.openai.com", "chatgpt.com"] };
  const second = { ...homeMade, workspace_id: "ws_h2", name: "home-2" };
  const app = await open(
    "../App.tsx",
    wide({
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [openaiHome] } },
      [`GET ${HUB}/v1/workspaces/ws_oa/signins`]: { body: { claude: false, chatgpt: true, checked_at: 3 } },
      [`POST ${HUB}/v1/workspaces`]: { status: 201, body: { workspace: second, runner: {} } },
      [`GET ${HUB}/v1/workspaces/ws_h2`]: { body: second },
      [`POST ${HUB}/v1/workspaces/ws_h2/terminal-ticket`]: { status: 201, body: { ticket: "tkt_5", expires_at: "2026-12-23T00:01:00Z" } },
    }),
  );
  await toNewTask(app);
  await signinSays(app, "chatgpt", "ChatGPT: Connected");
  await pressIn(app, "signin-claude-go");
  await app.waitFor("id:terminal-page-setup-token");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({ name: "home-2", egress: ["@claude-code", "@openai"] });
});

test("the agent picked says whether its sign-in is ready, and its sign-in is right there", async () => {
  const app = await open("../App.tsx", phone());
  await toNewTask(app);
  await app.waitUntil(() => app.accessibility("id:row-pays")?.label === "Pays with: Your Claude plan");
  expect(app.shows("id:agent-signin-go")).toBe(false);
  // Codex runs on ChatGPT's sign-in, which home does not hold.
  await pressIn(app, "workspace-agent-codex");
  await app.waitUntil(() => app.accessibility("id:workspace-agent-codex")?.selected === true);
  await app.waitFor("text:Codex needs your ChatGPT sign-in");
  await app.waitFor("id:agent-signin-go");
  await app.waitFor("text:Sign in with ChatGPT");
  // Its task is not sent without it.
  await typeIn(app, "workspace-name", "codex-work");
  await app.type("id:workspace-prompt", "Add a test");
  await app.press("id:workspace-create");
  await app.waitFor("text:Codex needs your ChatGPT sign-in first: press Sign in with ChatGPT.");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
  await app.waitFor("id:agent-signin");
  // Back to Claude Code: ready again.
  await pressIn(app, "workspace-agent-claude-code");
  await app.waitUntil(() => app.accessibility("id:row-pays")?.label === "Pays with: Your Claude plan");
  expect(app.shows("id:agent-signin-go")).toBe(false);
});

test("any agent's workspace reaches both Claude's and OpenAI's hosts, and names the agent in its task", async () => {
  const created = { status: 201, body: { workspace: made, runner: {} } };
  const app = await open(
    "../App.tsx",
    wide({ ...noRepos, [`POST ${HUB}/v1/workspaces`]: created, [`GET ${HUB}/v1/workspaces/ws_home/signins`]: { body: { claude: true, chatgpt: true, checked_at: 1 } } }),
  );
  await toNewTask(app);
  await signinSays(app, "chatgpt", "ChatGPT: Connected");
  await pressIn(app, "workspace-agent-teumi");
  await typeIn(app, "workspace-name", "teumi-work");
  await app.type("id:workspace-prompt", "Add a test");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({
    name: "teumi-work",
    egress: ["@claude-code", "@openai"],
    task: { prompt: "Add a test", agent: "teumi" },
    login_from: "ws_home",
  });
});

test("two workspaces holding sign-ins: Sign-ins from picks which one new workspaces copy", async () => {
  const other = { ...home, workspace_id: "ws_other", name: "work-signins", login_from: null };
  const created = { status: 201, body: { workspace: made, runner: {} } };
  const app = await open(
    "../App.tsx",
    wide({
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [copy, home, other] } },
      [`GET ${HUB}/v1/workspaces/ws_other/signins`]: { body: { claude: true, chatgpt: true, checked_at: 1 } },
      [`POST ${HUB}/v1/workspaces`]: created,
    }),
  );
  await toNewTask(app);
  await reveal(app, "login-from");
  await app.waitUntil(() => app.accessibility("id:login-from-ws_home")?.selected === true);
  // ws_copy holds none, so it is not offered.
  expect(app.shows("id:login-from-ws_copy")).toBe(false);
  await pressIn(app, "login-from-ws_other");
  await signinSays(app, "chatgpt", "ChatGPT: Connected");
  await typeIn(app, "workspace-name", "footer");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}").login_from).toBe("ws_other");
});

test("back from GitHub, the form kept before the trip is restored once", async () => {
  const created = { status: 201, body: { workspace: made, runner: {} } };
  const kept = JSON.stringify({
    v: 1,
    at: Date.now(),
    form: { name: "footer", repos: [{ repo: "acme/site", branch: "main", issue: "7" }], prompt: "Fix the footer", loginFrom: "", agent: "claude-code" },
  });
  const app = await open("../App.tsx", { ...wide({ [`POST ${HUB}/v1/workspaces`]: created }), storage: { ...storage, "laelaps.workspaces.draft": kept } });
  await toNewTask(app);
  await signinSays(app, "claude", "Claude: Connected");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  // Used once: gone from storage.
  expect((await app.storage())["laelaps.workspaces.draft"]).toBe(undefined);
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({
    name: "footer",
    egress: ["@claude-code", "@openai"],
    repos: [{ repo: "acme/site", branch: "main", issue: 7 }],
    github: "github_app",
    task: { prompt: "Fix the footer", agent: "claude-code" },
    login_from: "ws_home",
  });
});

test("a repo that is not owner/name is refused before any request", async () => {
  const app = await open("../App.tsx", wide());
  await toNewTask(app);
  await typeIn(app, "workspace-name", "footer");
  await typeIn(app, "repo-1", "not a repo");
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

test("a workspace that reaches OpenAI offers Codex, oh-my-pi and Teumi sign-ins; one opens the terminal", async () => {
  const app = await open("../App.tsx", agentNetwork());
  await toCopies(app);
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

test("a workspace made for Claude Code says it cannot reach ChatGPT's sign-in", async () => {
  const app = await open("../App.tsx", wide());
  await toCopies(app);
  await app.press("id:workspace-ws_home");
  await app.waitFor("id:terminal-login");
  await app.waitFor("text:This copy can't reach ChatGPT's sign-in. New ones can: sign in from Your computer.");
  expect(app.shows("id:terminal-codex-login")).toBe(false);
});

for (const [size, at] of [["wide", agentNetwork], ["phone", (extra: Record<string, Stub> = {}) => ({ ...agentNetwork(extra), width: 390, height: 844 })]] as const) {
  test(`an OpenAI-only workspace's page (${size}) offers no Claude programs, and says where Claude's sign-in is`, async () => {
    const app = await open("../App.tsx", at());
    await toCopies(app);
    await app.press("id:workspace-ws_codex");
    await app.waitFor("id:terminal-codex-login");
    await app.waitFor("text:This copy can't reach Claude's sign-in. New ones can: sign in from Your computer.");
    for (const program of ["login", "setup-token", "status"]) expect(app.shows(`id:terminal-${program}`)).toBe(false);
  });
}

test("a new task here asks for the picked agent on the workspace's machine, and shows a refusal", async () => {
  const refused = { status: 403, body: { error: "forbidden", message: "only the workspace's owner may run tasks there" } };
  const app = await open("../App.tsx", agentNetwork({ [`POST ${HUB}/v1/threads`]: refused }));
  await toCopies(app);
  await app.press("id:workspace-ws_codex");
  await app.waitFor("id:workspace-new-task");
  // Teumi until another is picked (M4-009f).
  await app.waitUntil(() => app.accessibility("id:task-agent-teumi")?.selected === true);
  await app.press("id:task-agent-codex");
  await app.type("id:task-prompt", "Fix the build");
  await app.press("id:task-start");
  await app.waitUntil(() => posts(app, "/v1/threads").length === 1);
  expect(JSON.parse(posts(app, "/v1/threads")[0].body ?? "{}")).toEqual({
    machine_id: "mch_ws_codex",
    agent: "codex",
    workspace: { path: "/workspace", spawn: "same_dir" },
    prompt: { parts: [{ type: "text", text: "Fix the build" }] },
  });
  await app.waitFor("text:That didn't go through (403): only the workspace's owner may run tasks there.");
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
    ...noRepos,
    [`GET ${HUB}/v1/github/repos`]: { body: ghList },
    [`GET ${HUB}/v1/github/branches?repo=acme%2Fapp`]: { body: { repo: "acme/app", account_login: "ann-work", default_branch: "main", branches: ["main", "dev", "release"], truncated: false } },
    ...extra,
  });

test("New task: a repo picked from the connected accounts' repos, then one of its branches", async () => {
  const created = { status: 201, body: { workspace: made, runner: {} } };
  const app = await open("../App.tsx", pickerNetwork({ [`POST ${HUB}/v1/workspaces`]: created }));
  await toNewTask(app);
  await reveal(app, "github-account-ann-personal");
  await reveal(app, "github-account-ann-work");
  await typeIn(app, "workspace-name", "footer");
  await typeIn(app, "repo-1", "app");
  await reveal(app, "repo-option-1-acme-app");
  expect(app.shows("id:repo-option-1-acme-lib")).toBe(false);
  await pressIn(app, "repo-option-1-acme-app");
  // Whose it is and which account reaches it; the default branch chosen, the others offered.
  await app.waitFor("text:Private · via @ann-work");
  await reveal(app, "repo-branch-1-pick-main");
  await app.waitUntil(() => app.accessibility("id:repo-branch-1-pick-main")?.selected === true);
  await pressIn(app, "repo-branch-1-pick-dev");
  await app.waitUntil(() => app.accessibility("id:repo-branch-1-pick-dev")?.selected === true);
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}").repos).toEqual([{ repo: "acme/app", branch: "dev" }]);
});

test("New task: install the app elsewhere, or add an org's repos, on GitHub", async () => {
  const app = await open("../App.tsx", pickerNetwork());
  await toNewTask(app);
  await reveal(app, "github-install");
  await pressIn(app, "github-install");
  await app.waitUntil(() => app.openedUrls().includes(INSTALL));
  // acme's installation covers only some repos; ann-personal's covers all.
  await pressIn(app, "github-manage-acme");
  await app.waitUntil(() => app.openedUrls().includes(ACME_MANAGE));
  expect(app.shows("id:github-manage-ann-personal")).toBe(false);
});

test("New task with no GitHub account says to connect one, and where that works", async () => {
  const app = await open("../App.tsx", wide(noRepos));
  await toNewTask(app);
  await app.waitFor("text:Connect GitHub to choose from your repos, or type owner/name.");
  await reveal(app, "github-link-off");
  expect(app.shows("id:repo-options-1")).toBe(false);
});

test("a hub without the repo list still takes a typed repo", async () => {
  const created = { status: 201, body: { workspace: made, runner: {} } };
  const app = await open("../App.tsx", wide({ ...noRepos, [`GET ${HUB}/v1/github/repos`]: { status: 404, body: { error: "not_found", message: "no route" } }, [`POST ${HUB}/v1/workspaces`]: created }));
  await toNewTask(app);
  await app.waitFor("text:This hub cannot list GitHub repos yet. Type owner/name.");
  await typeIn(app, "workspace-name", "footer");
  await typeIn(app, "repo-1", "acme/site");
  await app.press("id:workspace-create");
  await app.waitFor("id:workspace-page-ws_new");
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}").repos).toEqual([{ repo: "acme/site" }]);
});

// ---- M4-009d: oh-my-pi and Teumi on a Claude API key --------------------------------------------

const KEY = "sk-ant-api03-abcdefghijklmnopqrstuvwxyzWXYZ";
const savedKey = { name: "anthropic-key", kind: "agent_api_key", version: 1, hint: "WXYZ", created_at_ms: 1, updated_at_ms: 1 };
const keyBinding = { host: "api.anthropic.com", paths: ["/v1/*"], header: "x-api-key", source: "org_credential:anthropic-key" };
/** A hub with no Claude API key saved until it is PUT, and a create that answers `made`. */
const keyHub = (savedAtFirst: boolean) => {
  let saved = savedAtFirst;
  return {
    ...noRepos,
    [`GET ${HUB}/v1/secrets`]: () => ({ body: { secrets: saved ? [savedKey] : [] } }),
    [`PUT ${HUB}/v1/secrets/anthropic-key`]: () => {
      saved = true;
      return { status: 201, body: { secret: savedKey } };
    },
    [`POST ${HUB}/v1/workspaces`]: { status: 201, body: { workspace: { ...made, login_from: null, claude_api_key: true }, runner: {}, thread_id: "th_new", task_id: "tk_1" } },
    [`GET ${HUB}/v1/workspaces/ws_new`]: { body: { ...made, login_from: null, claude_api_key: true } },
  };
};
const puts = (app: { requests(): unknown[] }, path: string) => (app.requests() as Req[]).filter((r) => r.method === "PUT" && r.url === `${HUB}${path}`);

for (const [size, at] of [["wide", wide], ["phone", phone]] as const) {
  test(`oh-my-pi on a Claude API key (${size}): saved once, never shown, and the workspace binds it with no sign-in copy`, async () => {
    const app = await open("../App.tsx", at(keyHub(false)));
    await toNewTask(app);
        await signinSays(app, "claude", "Claude: Connected");
    // Claude Code has no key choice: it runs on the Claude plan's sign-in.
    await pressIn(app, "workspace-agent-claude-code");
    await reveal(app, "signin-claude-go");
    expect(app.shows("id:workspace-models")).toBe(false);
    await pressIn(app, "workspace-agent-omp");
    await reveal(app, "workspace-models");
    expect(app.accessibility("id:models-chatgpt")?.selected).toBe(true);
    // Nothing is asked of the hub's credentials until the key is chosen.
    expect((app.requests() as Req[]).some((r) => r.url === `${HUB}/v1/secrets`)).toBe(false);
    await pressIn(app, "models-claude-key");
    await app.waitUntil(() => app.accessibility("id:models-claude-key")?.selected === true);
    await app.waitFor("text:No Claude API key saved yet. Paste one below; it is saved once and never shown again.");
    await app.waitFor("text:oh-my-pi runs Claude models on your Claude API key, billed per use by Anthropic. This never uses your Claude plan: Claude Code needs the Claude sign-in instead. A task on the key copies none of your sign-ins, and Claude Code's sign-in is off in it.");
    // The ChatGPT sign-in line gives way to the key's.
    expect(app.shows("id:agent-signin")).toBe(false);
    // An API key is saved, sealed by the hub; the page shows its last four characters only.
    await typeIn(app, "claude-key-input", KEY);
    await pressIn(app, "claude-key-save");
    await app.waitFor("text:Your Claude API key is saved (ends in WXYZ).");
    const put = puts(app, "/v1/secrets/anthropic-key");
    expect(put.length).toBe(1);
    expect(JSON.parse(put[0].body ?? "{}")).toEqual({ kind: "agent_api_key", value: KEY });
    expect(app.shows("id:claude-key-input")).toBe(false);
    expect(app.texts().some((t) => t.includes("abcdefghijklmnop"))).toBe(false);
    await app.waitFor("id:claude-key-replace");
    // The workspace: the key's binding, the task on omp, and no sign-in copied or borrowed.
    await typeIn(app, "workspace-name", "footer");
    await app.type("id:workspace-prompt", "Fix the footer");
    await app.press("id:workspace-create");
    await app.waitFor("id:standing");
    const sent = posts(app, "/v1/workspaces");
    expect(sent.length).toBe(1);
    expect(JSON.parse(sent[0].body ?? "{}")).toEqual({
      name: "footer",
      egress: ["@claude-code", "@openai"],
      task: { prompt: "Fix the footer", agent: "omp" },
      credentials: { anthropic: keyBinding },
    });
    expect(sent[0].body?.includes("sk-ant")).toBe(false);
  });
}

test("Teumi on a Claude API key already saved: no key typed, and back to ChatGPT copies the sign-in again", async () => {
  const app = await open("../App.tsx", wide(keyHub(true)));
  await toNewTask(app);
    await signinSays(app, "claude", "Claude: Connected");
  await pressIn(app, "workspace-agent-teumi");
  await pressIn(app, "models-claude-key");
  await app.waitFor("text:Your Claude API key is saved (ends in WXYZ).");
  expect(app.shows("id:claude-key-input")).toBe(false);
  // Replace offers the field again, and Keep puts it away.
  await pressIn(app, "claude-key-replace");
  await app.waitFor("id:claude-key-input");
  await pressIn(app, "claude-key-keep");
  await app.waitUntil(() => !app.shows("id:claude-key-input"));
  await typeIn(app, "workspace-name", "teumi-key");
  await app.press("id:workspace-create");
  await app.waitUntil(() => posts(app, "/v1/workspaces").length === 1);
  expect(JSON.parse(posts(app, "/v1/workspaces")[0].body ?? "{}")).toEqual({
    name: "teumi-key",
    egress: ["@claude-code", "@openai"],
    credentials: { anthropic: keyBinding },
  });
  expect(puts(app, "/v1/secrets/anthropic-key").length).toBe(0);
});

test("on the key with none saved, create says to save it first, a plan token is refused, and nothing is sent", async () => {
  const app = await open("../App.tsx", phone(keyHub(false)));
  await toNewTask(app);
    await pressIn(app, "workspace-agent-omp");
  await pressIn(app, "models-claude-key");
  await app.waitFor("text:No Claude API key saved yet. Paste one below; it is saved once and never shown again.");
  await typeIn(app, "workspace-name", "footer");
  await app.press("id:workspace-create");
  await app.waitFor("text:Save your Claude API key first, or pick ChatGPT for this agent.");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
  // A Claude plan token is refused before any request: the plan is Claude Code's only.
  await typeIn(app, "claude-key-input", "sk-ant-oat01-abcdefghijklmnopqrstuvwxyz");
  await pressIn(app, "claude-key-save");
  await app.waitFor("text:That is a Claude plan sign-in token, not an API key. Make an API key in the Claude Console.");
  expect(puts(app, "/v1/secrets/anthropic-key").length).toBe(0);
  // Switching to Claude Code takes the key choice away: it runs on the Claude plan's sign-in.
  await pressIn(app, "workspace-agent-claude-code");
  await reveal(app, "signin-claude-go");
  expect(app.shows("id:workspace-models")).toBe(false);
  expect(app.shows("id:claude-key")).toBe(false);
});

for (const [size, at] of [["wide", wide], ["phone", phone]] as const) {
  test(`a workspace on a Claude API key (${size}) offers no Claude Code program and says why`, async () => {
    const onKey = { ...home, workspace_id: "ws_key", name: "keyed", egress: [...CLAUDE, "api.openai.com", "auth.openai.com", "chatgpt.com"], machine_id: "mch_ws_key", claude_api_key: true };
    const app = await open("../App.tsx", at({ [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [onKey, home] } }, [`GET ${HUB}/v1/workspaces/ws_key`]: { body: onKey } }));
    await toCopies(app);
    await app.press("id:workspace-ws_key");
    await app.waitFor("id:workspace-claude-key");
    await app.waitFor(
      "text:This copy runs Claude models on your Claude API key (Teumi and oh-my-pi, billed per use by Anthropic), so Claude Code's sign-in is off here.",
    );
    for (const program of ["login", "setup-token", "status"]) expect(app.shows(`id:terminal-${program}`)).toBe(false);
    await reveal(app, "workspace-models");
    // A new task here runs Teumi unless another agent is picked.
    await app.waitUntil(() => app.accessibility("id:task-agent-teumi")?.selected === true);
  });
}

// ---- the early start (M7-020) ----
const early = (app: App) => posts(app, "/v1/workspaces/early");
const EARLY = { egress: TASK.egress, repos: TASK.repos, github: TASK.github, login_from: TASK.login_from };
const earlyStarts = { [`POST ${HUB}/v1/workspaces/early`]: { body: { early: "started" } } };

test("the first words in the box ask for the task's copy, once, and Start sends the same request with the words", async () => {
  const app = await boxOn(wide, earlyStarts);
  expect(early(app).length).toBe(0);
  await app.type("id:home-prompt", "Fix the footer");
  await app.waitUntil(() => early(app).length === 1);
  // None of the words go before Start.
  expect(JSON.parse(early(app)[0].body ?? "{}")).toEqual(EARLY);
  await app.press("id:home-start");
  await app.waitFor("id:standing");
  expect(early(app).length).toBe(1);
  expect(posts(app, "/v1/workspaces").length).toBe(1);
  expect(sentBody(app)).toEqual(TASK);
});

test("a hub that refuses the early start is not heard of, and Start works", async () => {
  const app = await boxOn(phone, { [`POST ${HUB}/v1/workspaces/early`]: { status: 500, body: { error: "internal", message: "no" } } });
  await app.type("id:home-prompt", "Fix the footer");
  await app.waitUntil(() => early(app).length === 1);
  expect(app.shows("id:task-problem")).toBe(false);
  await app.press("id:home-start");
  await app.waitFor("id:standing");
  expect(sentBody(app)).toEqual(TASK);
});

test("New task asks early too, and a full copy waits for its Start", async () => {
  const app = await boxOn(wide, earlyStarts);
  await toNewTask(app);
  await app.waitUntil(() => app.accessibility("id:row-pays")?.label === "Pays with: Your Claude plan");
  await app.type("id:workspace-prompt", "Fix the footer");
  await app.waitUntil(() => early(app).length === 1);
  expect(JSON.parse(early(app)[0].body ?? "{}")).toEqual(EARLY);
  const other = await open("../App.tsx", wide(earlyStarts));
  await toCopies(other);
  await other.press("id:workspace-ws_copy");
  await other.waitFor("id:workspace-copy");
  await other.press("id:workspace-copy");
  await other.waitFor("id:new-workspace-page");
  await other.type("id:workspace-prompt", "Pricing");
  await new Promise((done) => setTimeout(done, 600));
  expect(early(other).length).toBe(0);
});

test("a repo that is still typed starts nothing", async () => {
  const app = await open("../App.tsx", wide({ ...earlyStarts, ...noRepos }));
  await app.waitFor("id:home-prompt");
  await toNewTask(app);
  await app.type("id:workspace-prompt", "Fix the footer");
  await typeIn(app, "repo-1", "acme/si");
  await new Promise((done) => setTimeout(done, 600));
  expect(early(app).length).toBe(0);
});

test("typing to a task whose computer sleeps wakes it, once", async () => {
  const asleep = { ...copy, machine_id: "mch_copy", run_state: "running" };
  const task = { thread_id: "th_launch", title: "Pricing page", machine_id: "mch_copy", status: "finished", agent: "teumi", updated_at: "2026-12-24T00:00:00Z" };
  const app = await open(
    "../App.tsx",
    wide({
      [`GET ${HUB}/v1/threads`]: { body: { threads: [task] } },
      [`GET ${HUB}/v1/threads/th_launch`]: { body: { ...task, events: [] } },
      [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [asleep, home] } },
      [`POST ${HUB}/v1/workspaces/ws_copy/early-wake`]: { body: { asked: true } },
    }),
  );
  await app.waitFor("id:session-th_launch");
  await app.press("id:session-th_launch");
  await app.waitFor("id:composer");
  const wakes = () => posts(app, "/v1/workspaces/ws_copy/early-wake").length;
  expect(wakes()).toBe(0);
  await app.type("id:composer", "Now the");
  await app.waitUntil(() => wakes() === 1);
  await app.type("id:composer", "Now the header");
  expect(wakes()).toBe(1);
});
