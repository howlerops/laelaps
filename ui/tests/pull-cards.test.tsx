// A task's pull requests in its conversation (APP-005): how they stand, and merging one after a question.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const PULLS = `${HUB}/v1/threads/th_1/pulls`;
type Req = { method: string; url: string; body?: string | null };
type Stub = { status?: number; body?: unknown };
type App = Awaited<ReturnType<typeof open>>;
const pull = (more: Record<string, unknown> = {}) => ({ repo: "acme/bars", number: 1, title: "Bars", state: "open", head: "c0ffee", into: "main", files: 12, added: 3, removed: 1, checks: "passed", can_merge: true, stop: null, ...more });

const start = async (first: Stub, merge: Stub = { status: 500, body: {} }) => {
  const hub = { list: first };
  const network = {
    [`GET ${PULLS}`]: () => hub.list,
    [`POST ${PULLS}/merge`]: () => merge,
  };
  const app = await open("./PullCardsAlone.tsx", { network: network as never, width: 700, height: 700 });
  await app.waitFor("id:pr-1");
  return { app, hub };
};
const merges = (app: App) => app.requests().filter((r: Req) => r.method === "POST").map((r: Req) => JSON.parse(r.body ?? "null"));

test("one press and a yes merge it, at the commit they saw", async () => {
  const { app } = await start({ body: { pulls: [pull()] } }, { body: pull({ state: "merged", can_merge: false }) });
  await app.waitFor("text:Every check passed.");
  expect(app.shows("text:acme/bars · 12 files changed")).toBe(true);
  await app.press("id:pr-merge-1");
  await app.waitFor("id:pr-ask-1");
  expect(app.texts().some((t) => t.includes("under your name on GitHub") && t.includes("goes live by itself"))).toBe(true);
  await app.press("id:pr-no-1");
  await app.waitFor("id:pr-merge-1");
  expect(merges(app)).toEqual([]);
  await app.press("id:pr-merge-1");
  await app.press("id:pr-yes-1");
  await app.waitFor("text:Merged into main.");
  expect(merges(app)).toEqual([{ repo: "acme/bars", number: 1, head: "c0ffee" }]);
  expect(app.shows("id:pr-merge-1")).toBe(false);
});

test("what stands in the way is said, and there is no button for it", async () => {
  const stop = { code: "checks_failed", words: "a check failed: linux. Ask in the task for a fix" };
  const { app, hub } = await start({ body: { pulls: [pull({ checks: "failed", can_merge: false, stop })] } });
  await app.waitFor("text:A check failed: linux. Ask in the task for a fix.");
  expect(app.shows("id:pr-merge-1")).toBe(false);
  // While the task works on it, and after.
  await app.press("id:run");
  await app.waitFor("text:The task is still working on it.");
  hub.list = { body: { pulls: [pull({ head: "beef" })] } };
  await app.press("id:run");
  await app.waitFor("id:pr-merge-1");
});

test("a merge that GitHub doesn't take says why", async () => {
  const { app } = await start({ body: { pulls: [pull({ checks: "hidden" })] } }, { status: 409, body: { error: "changed", message: "the task changed its code since you looked. Look again, then decide" } });
  await app.press("id:pr-merge-1");
  await app.press("id:pr-yes-1");
  await app.waitFor("text:The task changed its code since you looked. Look again, then decide.");
  expect(app.shows("id:pr-merge-1")).toBe(true);
});

test("without an answer from GitHub it is its name and the way there", async () => {
  for (const first of [{ status: 404, body: {} }, { body: { pulls: [{ repo: "acme/bars", number: 1, state: "unseen", can_merge: false }] } }]) {
    const { app } = await start(first);
    await app.waitUntil(() => app.requests().length > 0);
    expect(app.shows("text:Review on GitHub")).toBe(true);
    expect(app.shows("id:pr-merge-1")).toBe(false);
    expect(app.shows("id:pr-line-1")).toBe(false);
  }
});
