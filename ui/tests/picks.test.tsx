// When a task's agent asks, its model and its effort, changed while it works (ui/picks.ts, Picks.tsx).
import { expect, open, test } from "nsh/test";
import { pickBody, picksOf, pickWords } from "../picks";

const teumi = {
  current_mode_id: "default",
  modes: [
    { id: "default", name: "Ask" },
    { id: "acceptEdits", name: "Accept edits" },
    { id: "plan", name: "Plan" },
    { id: "bypassPermissions", name: "Bypass" },
  ],
  config_options: [
    { id: "mode", name: "Mode", category: "mode", type: "select", currentValue: "default", options: [{ value: "default", name: "Ask" }, { value: "plan", name: "Plan" }] },
    { id: "model", name: "Model", category: "model", type: "select", currentValue: "auto", options: [{ value: "auto", name: "Automatic" }, { value: "claude-opus-5", name: "claude-opus-5", description: "anthropic" }] },
    { id: "effort", name: "Effort", category: "thought_level", type: "select", currentValue: "default", options: [{ group: "g", name: "g", options: [{ value: "default", name: "The model's own" }, { value: "xhigh", name: "xhigh" }] }] },
    { id: "auto_fix", name: "Auto fix", type: "boolean", currentValue: true },
  ],
};

test("what a session lists, in plain words, the mode once and from the most asking on", () => {
  const picks = picksOf(teumi);
  expect(picks.map((p) => p.id)).toEqual(["mode", "model", "effort"]);
  expect(picks[0]!.choices.map((c) => c.name)).toEqual(["Only plans", "Asks first", "Edits by itself", "Doesn't ask"]);
  expect(picks[2]!.choices.map((c) => c.name)).toEqual(["The model's own", "Very high"]);
  expect(pickWords(picks)).toBe("Asks first");
  const set = { ...teumi, current_mode_id: "bypassPermissions", config_options: teumi.config_options.map((o) => (o.id === "model" ? { ...o, currentValue: "claude-opus-5" } : o)) };
  expect(pickWords(picksOf(set))).toBe("Doesn't ask · claude-opus-5");
});

test("a session that lists nothing to choose from offers nothing", () => {
  for (const state of [undefined, null, {}, { modes: [], current_mode_id: null, config_options: [] }, { modes: [{ id: "default", name: "Ask" }], current_mode_id: "default" }]) expect(picksOf(state)).toEqual([]);
  // Another agent's own modes keep its words.
  expect(picksOf({ current_mode_id: "build", modes: [{ id: "build", name: "Build" }, { id: "plan", name: "Plan" }] })[0]!.choices.map((c) => c.name)).toEqual(["Only plans", "Build"]);
});

test("a mode and an option go to the hub in their own fields", () => {
  expect(pickBody("mode", "default")).toEqual({ mode_id: "default" });
  expect(pickBody("model", "opus")).toEqual({ config: { id: "model", value: "opus" } });
});

const start = async (status = 202) => {
  const app = await open("./PicksAlone.tsx", {
    network: { "POST https://hub.test/v1/threads/th_1/session": { status, body: { status: "queued" } } },
    width: 700,
    height: 900,
  });
  await app.waitFor("id:picks");
  return app;
};

test("a choice counts as chosen when the agent has taken it, not when it was pressed", async () => {
  const app = await start();
  expect(app.shows("text:Doesn't ask · High")).toBe(true);
  await app.press("id:picks");
  await app.waitFor("id:pick-mode-default");
  await app.press("id:pick-mode-default");
  await app.waitFor("text:Changing…");
  expect(app.shows("text:Doesn't ask · High")).toBe(true);
  const sent = (await app.requests()).filter((r) => r.method === "POST");
  expect(sent.map((r) => JSON.parse(r.body ?? "{}"))).toEqual([{ mode_id: "default" }]);
  await app.press("id:picks-done");
  await app.waitFor("id:pick-mode-default", { state: "gone" });
  await app.press("id:taken");
  await app.waitFor("text:Asks first · High");
  await app.press("id:picks");
  await app.waitFor("id:pick-mode-default");
  expect(app.shows("text:Changing…")).toBe(false);
});

test("a refused change says so and leaves things as they were", async () => {
  const app = await start(403);
  await app.press("id:picks");
  await app.waitFor("id:pick-model-claude-opus-5");
  await app.press("id:pick-model-claude-opus-5");
  await app.waitFor("text:Only the person whose task this is can change it.");
  expect(app.shows("text:Changing…")).toBe(false);
});

test("while the task's computer sleeps, a change says when it counts", async () => {
  const app = await start();
  await app.press("id:sleep");
  await app.press("id:picks");
  await app.waitFor("id:pick-effort-low");
  await app.press("id:pick-effort-low");
  await app.waitFor("text:It changes when the task's computer is awake again.");
});

test("the mode, the model and the effort pressed one after another all go, in that order", async () => {
  // Jan 1 live run: the model pressed while the mode was on its way was dropped.
  const app = await start();
  await app.press("id:picks");
  await app.waitFor("id:pick-mode-default");
  await app.press("id:pick-mode-default");
  await app.press("id:pick-model-claude-opus-5");
  await app.press("id:pick-effort-low");
  await app.waitFor("text:Changing…");
  const until = Date.now() + 5_000;
  let bodies: unknown[] = [];
  while (Date.now() < until) {
    bodies = (await app.requests()).filter((r) => r.method === "POST").map((r) => JSON.parse(r.body ?? "{}"));
    if (bodies.length >= 3) break;
    await new Promise((r) => setTimeout(r, 50));
  }
  expect(bodies).toEqual([{ mode_id: "default" }, { config: { id: "model", value: "claude-opus-5" } }, { config: { id: "effort", value: "low" } }]);
});

test("a second press on the same choice before the first went replaces it", async () => {
  const app = await start();
  await app.press("id:picks");
  await app.waitFor("id:pick-effort-low");
  await app.press("id:pick-effort-low");
  await app.press("id:pick-effort-default");
  const until = Date.now() + 5_000;
  let bodies: unknown[] = [];
  while (Date.now() < until) {
    bodies = (await app.requests()).filter((r) => r.method === "POST").map((r) => JSON.parse(r.body ?? "{}"));
    if (bodies.some((b) => JSON.stringify(b).includes("\"default\""))) break;
    await new Promise((r) => setTimeout(r, 50));
  }
  expect(bodies.at(-1)).toEqual({ config: { id: "effort", value: "default" } });
});
