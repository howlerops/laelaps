// Words nobody asked to lose stay (standard §7): what is typed while an undo is on its way, what is half
// written when the idea is deleted, and an idea that somebody brought back while another was asked
// whether to delete it for good.
import { expect, open, test } from "nsh/test";
const HUB = "https://hub.test";
const ID = `${HUB}/v1/ideas/id_1`;
const ADA = { id: "u", name: "Ada" };
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
type Req = { method: string; url: string; body?: string | null };
const make = () => {
  const all: any[] = [];
  const add = (by: any, body: string) => all.push({ id: `iv_${all.length + 1}`, number: all.length + 1, base: all.length, title: "Pricing", body, by, created_at_ms: Date.now(), deleted: null });
  add(ADA, "It costs $20.");
  add({ ...ADA, agent: "teumi" }, "It costs $25.");
  const n = () => all.at(-1)!;
  const now = () => ({ id: "id_1", title: n().title, body: n().body, version: n().number, version_id: n().id, by: n().by, created_at_ms: 1, updated_at_ms: n().created_at_ms });
  let deleted: any[] = [{ id: "id_1", title: "Pricing", deleted: { by: ADA, at_ms: Date.now(), gone_at_ms: Date.now() + 1e9 } }];
  const calls: string[] = [];
  const network: any = {
    [`GET ${HUB}/v1/machines`]: { body: { machines: [] } },
    [`GET ${HUB}/v1/threads`]: { body: { threads: [] } },
    [`GET ${HUB}/v1/workspaces`]: { body: { workspaces: [] } },
    [`GET ${HUB}/v1/github/repos`]: { body: { accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false } },
    [`GET ${HUB}/v1/auth/options`]: { body: { email: true, github: false } },
    [`GET ${HUB}/v1/ideas`]: () => ({ body: { ideas: [{ ...now(), body: undefined }], next: null } }),
    [`GET ${HUB}/v1/ideas?deleted=1`]: () => ({ body: { ideas: deleted } }),
    [`DELETE ${ID}?for_good=1`]: () => (calls.push("purge"), { body: { id: "id_1", deleted: true } }),
    [`DELETE ${ID}`]: () => (calls.push("delete"), { body: { id: "id_1", deleted: true } }),
    [`GET ${ID}`]: () => ({ body: now() }),
    [`GET ${ID}/versions`]: () => ({ body: { versions: [...all].reverse(), next: null } }),
    [`GET ${ID}/versions/*`]: (r: Req) => ({ body: all.find((w) => r.url.endsWith(`/${w.id}`)) }),
    [`POST ${ID}/versions`]: (r: Req) => {
      add(ADA, JSON.parse(r.body ?? "{}").body);
      calls.push("post");
      return { body: now(), delay: 1500 };
    },
    [`POST ${ID}/live-ticket`]: { status: 404, body: { error: "not_found", message: "no" } },
    [`GET ${ID}/ask`]: { body: { thread_id: null, computer: null, computers: [] } },
    [`GET ${ID}/thoughts`]: { body: { thoughts: [] } },
    [`GET ${ID}/talks`]: { body: { talks: [] } },
    [`GET ${ID}/files`]: { body: { files: [], deleted: [] } },
  };
  return { all, calls, network, empty: () => (deleted = []) };
};
const start = (network: any) => open("../App.tsx", { storage: { "sm.hub": HUB, "sm.session": SESSION }, network, width: 1440, height: 900 });
const draftOf = (app: any) => JSON.parse(app.storage()["laelaps.idea.page.u.id_1"] ?? "null");
const toIdea = async (app: any) => {
  await app.waitFor("id:ideas-open");
  await app.press("id:ideas-open");
  await app.waitFor("id:idea-id_1"); await app.press("id:idea-id_1");
  await app.waitFor("id:idea-write");
};

test("words typed while an undo is on its way stay", async () => {
  const at = make();
  const app = await start(at.network);
  await toIdea(app);
  await app.press("id:last-change-undo");
  await app.waitUntil(() => at.calls.includes("post"));
  await app.press("id:idea-write");
  await app.waitFor("id:idea-text-edit");
  await app.type("id:idea-text-edit", "MY NEW WORDS");
  await app.waitUntil(() => draftOf(app)?.body?.includes("MY NEW WORDS"));
  await new Promise((r) => setTimeout(r, 3500));
  expect(!!draftOf(app)?.body?.includes("MY NEW WORDS")).toBe(true);
});

test("the question of Delete now goes when somebody brings the idea back", async () => {
  const at = make();
  const app = await start(at.network);
  await app.waitFor("id:ideas-open");
  await app.press("id:ideas-open");
  await app.waitFor("id:deleted-ideas"); await app.press("id:deleted-ideas");
  await app.waitFor("id:purge-id_1"); await app.press("id:purge-id_1");
  await app.waitFor("id:purge-idea-yes");
  at.empty(); // somebody else brought it back
  await app.waitFor("id:purge-idea-yes", { state: "gone", timeout: 15000 });
  expect(at.calls.includes("purge")).toBe(false);
});

test("deleting an idea half written keeps the unsaved words", async () => {
  const at = make();
  const app = await start(at.network);
  await toIdea(app);
  await app.press("id:idea-write");
  await app.waitFor("id:idea-text-edit");
  await app.type("id:idea-text-edit", "HALF WRITTEN");
  await app.waitUntil(() => draftOf(app)?.body?.includes("HALF WRITTEN"));
  await app.press("id:idea-more"); await app.waitFor("id:idea-delete"); await app.press("id:idea-delete");
  await app.waitFor("id:idea-dialog-yes");
  await app.press("id:idea-dialog-yes");
  await app.waitUntil(() => at.calls.includes("delete"));
  await new Promise((r) => setTimeout(r, 500));
  expect(!!draftOf(app)?.body?.includes("HALF WRITTEN")).toBe(true);
});
