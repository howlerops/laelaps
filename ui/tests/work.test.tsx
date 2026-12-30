// A task's steps and files on its page (docs/ux/steps.md), with a task that changed about 300 files: the
// panel in a wide window, the page a phone and a narrow window open instead, one file and the way back, by
// press and by key. The page opens from the copy of the task kept on the device; the stub hub adds nothing.
// The rules themselves are worksteps.test.mjs.
import { expect, open, test } from "nsh/test";
import { bigEdit, type Moment } from "./bigedit";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
type App = Awaited<ReturnType<typeof open>>;
const wide = { width: 1440, height: 900 };
const phone = { width: 390, height: 844 };

const start = async (moment: Moment, size: { width: number; height: number } = wide): Promise<App> => {
  const app = await open("../App.tsx", {
    storage: { "sm.hub": HUB, "sm.session": SESSION, "laelaps.task.u.th_1": JSON.stringify(bigEdit(moment)) },
    network: {
      [`GET ${HUB}/v1/machines`]: { body: { machines: [{ machine_id: "m_1", name: "laptop", presence: { state: "online" } }] } },
      [`GET ${HUB}/v1/threads`]: { body: { threads: [{ thread_id: "th_1", title: "Rename Modron to Teumi", machine_id: "m_1", status: moment === "working" ? "running" : "idle", agent: "teumi", workspace: "/workspace/teumi" }] } },
      [`GET ${HUB}/v1/threads/th_1`]: { status: 503, body: { error: "no", message: "no" } },
      [`POST ${HUB}/v1/threads/th_1/subscribe-ticket`]: { status: 503, body: { error: "no", message: "no" } },
    },
    ...size,
  });
  await app.waitFor("id:session-th_1");
  await app.press("id:session-th_1");
  await app.waitFor(size.width >= 1200 ? "id:side-panel" : "id:work-line");
  await app.waitFor(size.width >= 1200 ? "id:step-row-1" : "id:work-line");
  return app;
};
/** A picture for whoever looks the change over; only where the host draws one and CI made the folder. */
const shot = async (app: App, name: string) => {
  await app.wait(250);
  try {
    await app.screenshot(`shots/${name}`);
  } catch {
    // Headless draws nothing.
  }
};
const says = (app: App, words: string) => app.texts().some((t) => t.includes(words));

test("while it works: the step it is at is open, with why, what it used and what goes on", async () => {
  const app = await start("working");
  await shot(app, "web-working");
  expect(says(app, "The old names have to keep working, so every variable goes through one helper.")).toBe(true);
  await app.waitFor("id:step-now");
  // Five points, the last two not begun; only the one it is at is open.
  expect(app.count("id:step-next")).toBe(2);
  expect(app.count("id:step-why")).toBe(1);
  expect(app.accessibility("id:step-row-1")?.label).toBe("Rename crates and directories: done, 204 files. Open");
  // The command it ran before says how that went.
  await app.press("id:part-ran-1");
  await app.waitFor("text:Try 2, failed");
  // The plan is the panel: the conversation has no list of its own, and no fold of steps.
  expect(app.shows("id:plan")).toBe(false);
  expect(app.count("id:done-step-1")).toBe(1);
  expect(app.shows("id:done-step-3")).toBe(false);
});

test("from a step to its files, to one file, and back, in a wide window", async () => {
  const app = await start("done");
  await shot(app, "web-done");
  expect(app.count("id:step-why")).toBe(0);
  // One line for all that changed, however many files it was.
  expect(app.count("id:changed-files-m_1")).toBe(1);
  await app.press("id:step-row-3");
  await app.waitFor("id:part-changed");
  await app.press("id:part-changed");
  await app.waitFor("id:files-only");
  expect(says(app, "Step 3: Move paths and env vars, with fallbacks")).toBe(true);
  await app.press("id:files-only");
  await app.waitFor("id:files-only", { state: "gone" });
  // What can do harm stands first; what every file got is one row.
  await app.waitFor("id:file-.github/workflows/ci.yml");
  // One that is gone has no line that came.
  expect(app.accessibility("id:file-crates/old/Cargo.toml")?.label).toBe("crates/old/Cargo.toml: 0 added, 2 removed");
  await app.waitFor("text:Moved, 1");
  await shot(app, "web-files");
  expect(app.shows("id:file-crates/core/part-0/file_0.rs")).toBe(false);
  await app.press("id:group-crates/core");
  await app.waitFor("id:file-crates/core/own_10.rs");
  await app.press("id:file-crates/core/own_10.rs");
  await app.waitFor("id:file-view");
  // The conversation is under it; where a message is typed and the panel stay.
  await app.waitFor("id:composer");
  await app.waitFor("id:side-panel");
  await app.waitFor("id:file-hidden");
  expect(says(app, "1 line with only modron → teumi is hidden.")).toBe(true);
  expect(says(app, "use teumi::x;")).toBe(false);
  await shot(app, "web-file");
  await app.press("id:file-whole");
  await app.waitFor("text:use teumi::x;");
  await app.press("id:file-step-2");
  await app.waitFor("id:file-view", { state: "gone" });
  await app.waitFor("id:step-why");
});

test("a file is found by its name", async () => {
  const app = await start("done");
  await app.press("id:work-files");
  await app.type("id:files-find", "file_22");
  await app.waitFor("text:11 files found");
  await app.waitFor("id:file-docs/guide/part-8/file_224.md");
});

test("lines in the conversation open what they are about", async () => {
  const app = await start("done");
  await app.press("id:done-step-1");
  await app.waitFor("id:step-why");
  expect(says(app, "4 searches, 17 files read")).toBe(true);
  await app.press("id:changed-files-m_1");
  await app.waitFor("id:files-find");
});

test("a step that ended the run is open, and says what failed", async () => {
  const app = await start("failed");
  await app.waitFor("id:step-why");
  await app.press("id:part-ran-1");
  await app.waitUntil(() => says(app, "cannot find teumi-x86_64"));
  await shot(app, "web-failed");
  expect(app.accessibility("id:step-row-4")?.label).toMatch(/^Update install, upgrade, release and Homebrew: failed, 8 files/);
});

test("without a plan a step is named by the agent's own words", async () => {
  const app = await start("noplan");
  await app.waitUntil(() => says(app, "made no plan, so a step begins where it spoke."));
  expect(app.accessibility("id:step-row-5")?.label).toBe("Every name is final now: done, 9 files. Open");
  // In the conversation those words stand right above, so the line says what was done.
  expect(says(app, "Changed 9 files")).toBe(true);
  await shot(app, "web-noplan");
});

test("on a phone one line opens the page, and Back leads out level by level", async () => {
  const app = await start("working", phone);
  expect(app.shows("id:side-panel")).toBe(false);
  expect(app.accessibility("id:work-line")?.label).toMatch(/^What it did: Move paths and env vars, with fallbacks\. Step 3 of 5, \d+ files so far$/);
  await shot(app, "phone-talk");
  await app.press("id:work-line");
  await app.waitFor("id:work-page");
  await app.waitFor("id:step-now");
  await shot(app, "phone-steps");
  await app.press("id:part-changed");
  await app.waitFor("id:files-only");
  await shot(app, "phone-files");
  await app.press("id:group-crates/core");
  await app.press("id:file-crates/core/own_15.rs");
  await app.waitFor("id:file-view");
  await shot(app, "phone-file");
  await app.press("id:file-back");
  await app.waitFor("id:file-view", { state: "gone" });
  await app.waitFor("id:files-only");
  await app.press("id:work-back");
  await app.waitFor("id:work-page", { state: "gone" });
  await app.waitFor("id:composer");
});

test("between the two widths the page takes the task's place", async () => {
  const app = await start("done", { width: 1000, height: 800 });
  await app.press("id:changed-files-m_1");
  await app.waitFor("id:work-page");
  await app.waitFor("id:files-find");
  await shot(app, "narrow-files");
  await app.keyboard.press("escape");
  await app.waitFor("id:work-page", { state: "gone" });
});

test("the keys alone: down to a row, open it, close it, and Escape back", async () => {
  const app = await start("done");
  await app.press("id:step-row-1");
  await app.waitFor("id:step-why");
  await app.keyboard.press("left");
  await app.waitFor("id:step-why", { state: "gone" });
  await app.keyboard.press("down");
  await app.keyboard.press("right");
  await app.waitFor("id:step-why");
  expect(app.accessibility("id:step-row-2")?.label).toMatch(/Close$/);
  await app.press("id:work-files");
  await app.press("id:file-.github/workflows/ci.yml");
  await app.waitFor("id:file-view");
  await app.keyboard.press("escape");
  await app.waitFor("id:file-view", { state: "gone" });
});
