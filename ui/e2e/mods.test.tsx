// UX-005: a mod from a real UI folder, through the real hub. run.sh runs the whole suite first with
// no UI folder (`env.mods` null: nothing from mods anywhere), then this file again with `HOME` in a
// temporary folder whose `~/.config/laelaps/ui/mods/sidebar.row.trailing/timer.js` is the example
// `laelaps ui init` writes (`env.mods.safe` false), and once more in safe mode
// (`LAELAPS_UI_SAFE=1`, `env.mods.safe` true). The timer shows on the working row in the terminal
// host only: the web page never runs mods, headless runs as a phone, and safe mode loads none.
import { expect, open, test } from "nsh/test";
import { env } from "./env.gen";
import { addThread, machine as sharedMachine, session, storage, target, unique } from "./hubapi";

const APP = "../App.tsx";
const wide = { width: 1440, height: 900 };
const mods = env.mods as null | { safe: boolean; shot?: string };

test("a timer mod in the UI folder shows on each working row in the terminal app, and nowhere else", async () => {
  const machine = await sharedMachine();
  const working = await addThread(machine.machine_id, unique("Long build"), "running");
  const idle = await addThread(machine.machine_id, unique("Notes"), "idle");
  const app = await open(APP, { storage: storage(await session()), network: "live", ...wide });
  await app.waitFor(`id:session-${working.thread_id}`, { timeout: 15000 });
  await app.waitFor(`id:session-${idle.thread_id}`, { timeout: 15000 });
  if (mods && !mods.safe && target === "tui") {
    // m:ss since it started working, ticking.
    await app.waitFor(`id:mod-timer-${working.thread_id}`, { timeout: 10000 });
    const timer = () => app.texts().filter((t) => /^\d+:\d\d$/.test(t));
    await app.waitUntil(() => timer().length > 0);
    const first = timer()[0];
    await app.waitUntil(() => timer()[0] !== first, { timeout: 5000 });
    expect(app.shows(`id:mod-timer-${idle.thread_id}`)).toBe(false);
    if (mods.shot) await app.screenshot(mods.shot);
    // Settings lists it, on.
    await app.press("id:settings");
    await app.waitFor("id:settings-mod-sidebar.row.trailing/timer");
  } else {
    await app.wait(2500);
    expect(app.shows(`id:mod-timer-${working.thread_id}`)).toBe(false);
    expect(app.texts().some((t) => /^\d+:\d\d$/.test(t))).toBe(false);
    // LAELAPS_UI_SAFE reaches the local hosts; the web page's safe mode is `?safe` (tests/profile.test.tsx).
    if (mods?.safe && target !== "web") await app.waitFor("id:safe-banner");
  }
});
