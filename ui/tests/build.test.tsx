// "Build it" on an idea (screens/Build.tsx, APP-002): the page and its sketch become a brief, the brief
// starts a cloud task, and the idea says what came of it.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const ADA = { id: "u", name: "Ada" };
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const PAGE = `A page that shows how sorting works. ${"It has bars that move. ".repeat(40)}`;
const home = { workspace_id: "ws_home", name: "claude-home", run_state: "running", instance: "standard-2", egress: [], repos: [], launch_thread_id: null, login_from: null };
const made = { ...home, workspace_id: "ws_new", name: "build-sorting", repos: [], launch_thread_id: "th_new", login_from: "ws_home" };
const idea = { id: "id_1", title: "Sorting", body: PAGE, version: 3, version_id: "iv_3", by: ADA, created_at_ms: 1, updated_at_ms: 3 };
const sketch = { id: "ids_1", title: "The bars", version: 2, by: ADA, updated_at_ms: 2, link: null, versions: [{ number: 2, title: "The bars", by: ADA, created_at_ms: 2, url: null }] };
const brief = {
  number: 1,
  version: 3,
  title: "Sorting",
  sketch: { id: "ids_1", number: 2 },
  prompt: 'Build "Sorting" from brief 1.\n\nRead all of brief-1.md first, then look at sketch-1.html.',
  files: [
    { name: "brief-1.md", mime_type: "text/markdown", text: `# Sorting\n\n${PAGE}` },
    { name: "sketch-1.html", mime_type: "text/html", text: "<h1>Bars</h1>" },
  ],
};
const built = { ...brief, by: ADA, created_at_ms: 4, repos: ["acme/sorting"], workspace_id: "ws_new", thread_id: "th_new", pulls: [{ repo: "acme/sorting", number: 1, url: "https://github.com/acme/sorting/pull/1" }], prompt: undefined, files: undefined, app: null };
const repo = (name: string) => ({ repo: `acme/${name}`, owner: "acme", name, account_login: "ada", private: true, default_branch: "main", push: true });

type Req = { method: string; url: string; body?: string | null };
type Stub = { status?: number; body?: unknown };
type App = Awaited<ReturnType<typeof open>>;
const start = (extra: Record<string, Stub | ((r: Req) => Stub)> = {}, width = 1440) => {
  let files = 0;
  const network: Record<string, Stub | ((r: Req) => Stub)> = {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [home] } },
    [`GET ${HUB}/v1/workspaces/ws_home`]: { body: home },
    [`GET ${HUB}/v1/workspaces/ws_home/signins`]: { body: { claude: true, chatgpt: false, checked_at: 1 } },
    [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [repo("sorting"), repo("site")], install_url: null, master_key: true, truncated: false } },
    [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
    [`GET ${HUB}/v1/ideas`]: { body: { ideas: [{ ...idea, body: undefined }], next: null } },
    [`GET ${HUB}/v1/ideas/id_1`]: { body: idea },
    [`GET ${HUB}/v1/ideas/id_1/ask`]: { body: { thread_id: null, computer: null, computers: [] } },
    [`GET ${HUB}/v1/ideas/id_1/thoughts`]: { body: { thoughts: [] } },
    [`GET ${HUB}/v1/ideas/id_1/talks`]: { body: { talks: [] } },
    [`GET ${HUB}/v1/ideas/id_1/sketches`]: { body: { sketches: [sketch] } },
    [`GET ${HUB}/v1/ideas/id_1/builds`]: { body: { builds: [] } },
    [`POST ${HUB}/v1/ideas/id_1/builds`]: { status: 201, body: brief },
    [`POST ${HUB}/v1/attachments`]: (r) => {
      const { name, mime_type, size } = JSON.parse(r.body ?? "{}");
      files += 1;
      return { status: 201, body: { upload_url: `${HUB}/upload/${files}`, part: { type: "file", name, mime_type, size, url: `${HUB}/v1/attachments/att_${files}/content?sig=x` } } };
    },
    [`PUT ${HUB}/upload/1`]: { body: {} },
    [`PUT ${HUB}/upload/2`]: { body: {} },
    [`POST ${HUB}/v1/workspaces`]: { status: 201, body: { workspace: made, runner: {}, thread_id: "th_new", task_id: "tk_1" } },
    [`GET ${HUB}/v1/workspaces/ws_new`]: { body: made },
    [`GET ${HUB}/v1/threads/th_new/links`]: { body: { links: [] } },
    ...extra,
  };
  return open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": SESSION }, network: network as Record<string, Stub>, width, height: 900 });
};
const press = async (app: App, id: string) => {
  await app.waitFor(id);
  await app.press(id);
};
const toIdea = async (app: App) => {
  await press(app, "id:ideas-open");
  await press(app, "id:idea-id_1");
  await app.waitFor("id:idea-page-id_1");
};
const posts = (app: App, path: string) => app.requests().filter((r: Req) => r.method === "POST" && r.url === `${HUB}${path}`);

for (const [size, width] of [["wide", 1440], ["phone", 390]] as const) {
  test(`${size}: with a page and a sketch, one press asks where the code goes and starts a task from the brief`, async () => {
    const app = await start({}, width);
    await toIdea(app);
    await press(app, "id:next-build-it");
    // The first time it has to know the repo. Nothing has started before that.
    await app.waitFor("text:Which repo should the app's code go in?");
    expect(posts(app, "/v1/workspaces").length).toBe(0);
    await press(app, "id:starting-repo-acme-sorting");
    await app.waitUntil(() => posts(app, "/v1/workspaces").length === 1);
    const sent = JSON.parse(posts(app, "/v1/workspaces")[0]!.body ?? "{}");
    expect(sent.build).toEqual({ idea: "id_1", number: 1 });
    expect(sent.repos).toEqual([{ repo: "acme/sorting", branch: "main" }]);
    expect(sent.name).toBe("build-sorting");
    expect(sent.task.prompt).toBe(brief.prompt);
    expect(sent.task.files.map((f: { name: string }) => f.name)).toEqual(["brief-1.md", "sketch-1.html"]);
    expect(sent.login_from).toBe("ws_home");
    expect(sent.task.model).toBe("claude-opus-5-6");
  });

  test(`${size}: the model that builds it is said before the press, and another one goes with the task and is remembered`, async () => {
    const app = await start({}, width);
    await toIdea(app);
    await app.waitFor("id:next-build-it");
    expect(app.shows("text:On your Claude plan, built with:")).toBe(true);
    expect(app.shows("text:Opus 5.6")).toBe(true);
    expect(app.shows("text:about half the cost")).toBe(true);
    await press(app, "id:build-model-claude-sonnet-5-6");
    await press(app, "id:next-build-it");
    // Both files show at once, while the first is still on its way.
    await app.waitFor("text:brief-1.md");
    expect(app.shows("text:sketch-1.html")).toBe(true);
    await press(app, "id:starting-repo-acme-sorting");
    await app.waitUntil(() => posts(app, "/v1/workspaces").length === 1);
    expect(JSON.parse(posts(app, "/v1/workspaces")[0]!.body ?? "{}").task.model).toBe("claude-sonnet-5-6");
    // The next build starts from the same choice; this puts Teumi's own back for the other tests.
    if (size !== "wide") return;
    await toIdea(app);
    await press(app, "id:build-model-claude-opus-5-6");
  });
}

test("the app can have a new private repo, made with one press, and the task goes on with it", async () => {
  const at = (owner: string, can: boolean) => ({ id: owner.length, account_login: "ada", owner, owner_type: "Organization", repository_selection: "selected", manage_url: null, can_create: can });
  const list = { accounts: [], installations: [at("acme", true), at("closed", false)], repos: [repo("site")], install_url: null, master_key: true, truncated: false };
  let answer: Stub = { status: 409, body: { error: "name_taken", message: "acme has repos of that name already. Pick one" } };
  const app = await start({ [`GET ${HUB}/v1/github/repos`]: { body: list }, [`POST ${HUB}/v1/github/repos`]: () => answer });
  await toIdea(app);
  await press(app, "id:next-build-it");
  await press(app, "id:starting-repo-new-acme");
  await app.waitFor("text:Acme has repos of that name already. Pick one.");
  answer = { body: { repo: "acme/sorting", push: false } };
  await press(app, "id:starting-repo-new-acme");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Ask an owner of acme to give you access")));
  expect(posts(app, "/v1/workspaces").length).toBe(0);
  answer = { body: { repo: "acme/sorting", push: true } };
  await press(app, "id:starting-repo-new-acme");
  await app.waitUntil(() => posts(app, "/v1/workspaces").length === 1);
  expect(JSON.parse(posts(app, "/v1/workspaces")[0]!.body ?? "{}").repos).toEqual([{ repo: "acme/sorting" }]);
  expect(JSON.parse(posts(app, "/v1/github/repos")[0]!.body ?? "{}")).toEqual({ owner: "acme", title: "Sorting" });
  expect(app.shows("id:starting-repo-new-closed")).toBe(false);
});

test("one that was built has its task and its pull request, and goes to the same repo again", async () => {
  const app = await start({ [`GET ${HUB}/v1/ideas/id_1/builds`]: { body: { builds: [built] } } });
  await toIdea(app);
  await app.waitFor("id:idea-builds");
  expect(app.shows("id:build-pull-1")).toBe(true);
  expect(app.shows("text:Build it again")).toBe(true);
  await press(app, "id:next-build-it");
  await app.waitUntil(() => posts(app, "/v1/workspaces").length === 1);
  expect(JSON.parse(posts(app, "/v1/workspaces")[0]!.body ?? "{}").repos[0].repo).toBe("acme/sorting");
});

test("one that didn't start says why on the idea, and what was typed for another task is still there", async () => {
  const app = await start({ [`POST ${HUB}/v1/workspaces`]: { status: 503, body: { error: "unavailable", message: "no room" } } });
  await app.waitFor("id:home-prompt");
  await app.type("id:home-prompt", "Fix the footer");
  await toIdea(app);
  await press(app, "id:next-build-it");
  await press(app, "id:starting-repo-none");
  await app.waitFor("id:build-failed");
  expect(app.shows("id:idea-page-id_1")).toBe(true);
  await press(app, "id:new-task");
  await app.waitFor("id:home-prompt");
  expect(app.value("id:home-prompt")).toBe("Fix the footer");
});

test("it can be taken back while it asks, and then nothing starts", async () => {
  const app = await start();
  await toIdea(app);
  await press(app, "id:next-build-it");
  await app.waitFor("id:starting-repo");
  await press(app, "id:starting-change");
  await app.waitFor("id:idea-page-id_1");
  expect(posts(app, "/v1/workspaces").length).toBe(0);
});

test("a page that says little is asked about first, and can be built all the same", async () => {
  const app = await start({ [`GET ${HUB}/v1/ideas/id_1`]: { body: { ...idea, body: "Bars that sort." } } });
  await toIdea(app);
  await app.waitFor("id:next-interview-me");
  expect(app.shows("id:next-build-it")).toBe(true);
});

const shown = (number: number) => ({ id: `apv_${number}`, number, title: "Sorting", files: 5, bytes: 9000, commit: null, changed: false, by: { ...ADA, agent: "teumi" }, created_at_ms: number });
/** The hub's answer to a press: an address for this once. */
const opens = (id: string) => ({ [`POST ${HUB}/v1/apps/${id}/open`]: { status: 201, body: { url: `https://app.test/open/${id}` } } });

test("an app its task showed opens from the idea", async () => {
  const app = await start({ [`GET ${HUB}/v1/ideas/id_1/builds`]: { body: { builds: [{ ...built, app: "apv_2" }] } }, ...opens("apv_2") });
  await toIdea(app);
  await press(app, "id:build-app-1");
  await app.waitUntil(() => app.openedUrls().includes("https://app.test/open/apv_2"));
});

test("the task has it too, with the versions before it", async () => {
  const app = await start({ [`GET ${HUB}/v1/ideas/id_1/builds`]: { body: { builds: [built] } }, [`GET ${HUB}/v1/threads/th_new/apps`]: { body: { apps: [shown(2), shown(1)] } }, ...opens("apv_1"), ...opens("apv_2") }, 390);
  await toIdea(app);
  await press(app, "id:build-open-1");
  await press(app, "id:task-app-open");
  await app.waitUntil(() => app.openedUrls().includes("https://app.test/open/apv_2"));
  expect(app.shows("id:task-app-open-1")).toBe(false);
  await press(app, "id:task-app-earlier");
  await press(app, "id:task-app-open-1");
  await app.waitUntil(() => app.openedUrls().includes("https://app.test/open/apv_1"));
});

test("one that can't be opened says so, and a task that showed nothing has no word of it", async () => {
  const gone = { [`POST ${HUB}/v1/apps/apv_1/open`]: { status: 404, body: { error: "not_found", message: "no such app here" } } };
  const app = await start({ [`GET ${HUB}/v1/ideas/id_1/builds`]: { body: { builds: [{ ...built, app: "apv_1" }] } }, ...gone });
  await toIdea(app);
  await press(app, "id:build-app-1");
  await app.waitUntil(() => app.texts().some((t) => t.includes("isn't kept any more")));
  expect(app.openedUrls()).toEqual([]);
  await press(app, "id:build-open-1");
  await app.waitFor("id:standing");
  expect(app.shows("id:task-app")).toBe(false);
});
