// UI mods in the app (UX-005, standard §11.4) against a stub hub, with the UI folder served by
// stand-ins for `fs/promises` and `os` (headless, `platform.os` as macOS): each slot draws what its mod returns
// with the app's own components; a mod that throws, runs too long or returns the wrong shape is
// turned off with a toast naming it; Settings lists the mods with a switch each. Where mods do not
// run (phones, the web page) the slots stay empty. The mods run in the real sandbox (ui/ext/sm-mods).
// With a real folder in the terminal host: e2e/mods.test.tsx.
import { expect, open, test } from "nsh/test";

const HUB = "https://hub.test";
const SESSION = JSON.stringify({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" });
const machines = [{ machine_id: "m_1", name: "laptop", presence: { state: "online" } }];
const startedAt = () => new Date(Date.now() - 125_000).toISOString();
const threads = () => [
  {
    thread_id: "th_wait",
    title: "pricing page",
    machine_id: "m_1",
    status: "waiting",
    updated_at: startedAt(),
    pending_interrupts: [{ interrupt_id: "int_1", kind: "permission", title: "Allow pnpm db:migrate", options: [{ option_id: "allow", name: "Allow" }] }],
  },
  { thread_id: "th_run", title: "website", machine_id: "m_1", status: "running", updated_at: startedAt() },
];
const base = () => ({
  [`GET ${HUB}/v1/machines`]: { body: { machines } },
  [`GET ${HUB}/v1/threads`]: { body: { threads: threads() } },
  [`GET ${HUB}/healthz`]: { body: { name: "hub" } },
  [`GET ${HUB}/v1/ui/profile`]: { status: 404, body: { error: "not_found" } },
  [`GET ${HUB}/v1/threads/*/events*`]: { body: "", open: true },
  [`GET ${HUB}/v1/threads/*`]: { body: { thread_id: "th_run", status: "running", events: [] } },
});
const storage = (extra: Record<string, string> = {}) => ({ "sm.hub": HUB, "sm.session": SESSION, ...extra });
const wide = { width: 1440, height: 900 };

// The example from `sm ui init` (crates/runner/assets/mods/timer.js).
const TIMER = `export default function timer({ session, now }) {
  if (session.status !== "working" || !session.startedAt) return null;
  const seconds = Math.max(0, Math.floor((now - session.startedAt) / 1000));
  const h = Math.floor(seconds / 3600);
  const m = Math.floor((seconds % 3600) / 60);
  const s = String(seconds % 60).padStart(2, "0");
  const text = h > 0 ? \`\${h}:\${String(m).padStart(2, "0")}:\${s}\` : \`\${m}:\${s}\`;
  return { text, tone: "working" };
}`;

const HOME = "/home/ada";
const DIR = `${HOME}/.config/sprite-machine/ui`;

/** Stand-ins for the folder: `files` relative to the UI folder. */
function folder(files: Record<string, string>) {
  const all: Record<string, string> = {};
  for (const [rel, text] of Object.entries(files)) all[`${DIR}/${rel}`] = text;
  const missing = (path: string) => Object.assign(new Error(`ENOENT: ${path}`), { code: "ENOENT" });
  const list = (path: string) => {
    const names = new Set<string>();
    for (const file of Object.keys(all)) if (file.startsWith(`${path}/`)) names.add(file.slice(path.length + 1).split("/")[0]);
    if (!names.size) throw missing(path);
    return [...names];
  };
  return {
    "fs/promises": {
      readdir: (path: string) => list(path),
      readFile: (path: string) => {
        if (!(path in all)) throw missing(path);
        return all[path];
      },
      stat: (path: string) => {
        if (!(path in all)) throw missing(path);
        return { size: all[path].length, mtimeMs: 1 };
      },
    },
    os: { homedir: HOME },
  };
}

/** Opens the app headless as a local host (`platform.os` "macos"; a headless macOS window needs a
 * capability the app does not ask for) with `files` in the UI folder. */
const openWith = (files: Record<string, string>, network: Record<string, unknown> = {}, extra: Record<string, string> = {}) =>
  open("../App.tsx", { storage: storage(extra), network: { ...base(), ...network }, modules: { ...folder(files), nsh: { "platform.os": "macos" } }, ...wide } as never);

type App = Awaited<ReturnType<typeof open>>;
/** The timer's text on screen ("2:05"). */
const timer = (app: App) => app.texts().find((t) => /^\d+:\d\d$/.test(t));

/** Runs `step`; false when the target does not support it (`ERR_NSH_TEST_UNSUPPORTED`: a headless-only
 * step under `--target tui` or `web`). */
async function headlessOnly(step: () => Promise<unknown>): Promise<boolean> {
  try {
    await step();
    return true;
  } catch (error) {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return false;
    throw error;
  }
}

test("each slot draws what its mod returns: a timer on the working row, buttons, a footer, a home section, palette entries", async () => {
  const sent: string[] = [];
  await headlessOnly(async () => {
    const app = await openWith(
      {
        "mods/sidebar.row.trailing/timer.js": TIMER,
        "mods/sidebar.row.trailing/timer.json": '{"permissions": []}',
        "mods/session.header.actions/tests.js": 'export default () => [{ label: "Run tests", action: { prompt: "run the tests" } }];',
        "mods/session.footer/where.js": "export default ({ machine }) => `Running on ${machine.name}`;",
        "mods/home.section/counts.js": 'export default ({ sessions }) => ({ title: "Counts", rows: [`${sessions.length} sessions`, { text: `${sessions.filter((s) => s.status === "working").length} working`, tone: "working" }] });',
        "mods/palette.commands/go.js": 'export default () => [{ label: "Settings from a mod", action: { command: "settings" } }];',
      },
      {
        [`POST ${HUB}/v1/threads/th_run/prompts`]: (request: { body?: string }) => {
          sent.push(request.body ?? "");
          return { body: { status: "started" } };
        },
      },
    );
    // The timer on the working row only, as m:ss, about 2:05.
    await app.waitFor("id:mod-timer-th_run");
    await app.waitFor("text:/^2:0\\d$/");
    expect(app.shows("id:mod-timer-th_wait")).toBe(false);
    // It ticks.
    const before = timer(app);
    await app.waitUntil(() => timer(app) !== before, { timeout: 4000 });
    // The home section, under what needs you.
    await app.waitFor("text:Counts");
    await app.waitFor("text:2 sessions");
    await app.waitFor("text:1 working");
    // The session's footer and its header button, which sends its prompt to this session.
    await app.press("id:session-th_run");
    await app.waitFor("text:Running on laptop");
    await app.press("id:mod-tests-0");
    await app.waitUntil(() => sent.length === 1);
    expect(JSON.parse(sent[0]).parts).toEqual([{ type: "text", text: "run the tests" }]);
    // The palette entry runs a palette command.
    await app.keyboard.press("mod+k");
    await app.waitFor("text:Settings from a mod");
    await app.press("text:Settings from a mod");
    await app.waitFor("id:settings-ui");
    // Settings lists the mods, each with its switch.
    await app.waitFor("id:settings-mod-sidebar.row.trailing/timer");
    expect(app.shows("id:mod-switch-home.section/counts")).toBe(true);
  });
});

test("a mod that throws, runs too long, returns the wrong shape or asks for a permission is turned off, named in a toast", async () => {
  await headlessOnly(async () => {
    const app = await openWith({
      "mods/sidebar.row.trailing/timer.js": TIMER,
      "mods/sidebar.row.trailing/boom.js": 'export default () => { throw new Error("boom"); };',
      "mods/sidebar.row.trailing/spin.js": "export default () => { for (;;) {} };",
      "mods/home.section/shape.js": "export default () => 42;",
      "mods/home.section/sneaky.js": "export default () => ({ title: typeof fetch + typeof process + typeof nsh, rows: [] });",
      "mods/session.footer/asks.js": "export default () => 'hello';",
      "mods/session.footer/asks.json": '{"permissions": ["network"]}',
      "mods/palette.commands/broken.js": "export default (",
    });
    await app.waitFor("text:/^Mod sidebar.row.trailing\\/boom is off: threw: boom/");
    await app.waitFor("text:/^Mod sidebar.row.trailing\\/spin is off: took too long/");
    await app.waitFor("text:/^Mod home.section\\/shape is off: returned the wrong shape/");
    await app.waitFor("text:/^Mod session.footer\\/asks is off: it asks for network/");
    await app.waitFor("text:/^Mod palette.commands\\/broken is off: did not load/");
    // The others keep going: the timer, and a mod that finds no host in its globals.
    await app.waitFor("id:mod-timer-th_run");
    await app.waitFor("text:undefinedundefinedundefined");
    // Settings says why each is off; the person can turn one off (kept on this computer).
    await app.press("id:settings");
    await app.waitFor("text:/^Turned off: threw: boom/");
    await app.waitFor("text:/^Not loaded: it asks for network/");
    await app.press("id:mod-switch-sidebar.row.trailing/timer");
    await app.waitFor("id:mod-timer-th_run", { state: "gone" });
    expect(JSON.parse(app.storage()["sm.mods.off"])).toEqual(["sidebar.row.trailing/timer"]);
  });
});

test("a mod turned off stays off at the next launch", async () => {
  await headlessOnly(async () => {
    const app = await openWith({ "mods/sidebar.row.trailing/timer.js": TIMER }, {}, { "sm.mods.off": JSON.stringify(["sidebar.row.trailing/timer"]) });
    await app.waitFor("id:session-th_run");
    await app.press("id:settings");
    await app.waitFor("id:settings-mod-sidebar.row.trailing/timer");
    expect(app.shows("text:Off")).toBe(true);
    expect(app.shows("id:mod-timer-th_run")).toBe(false);
  });
});

test("phones and the web page run no mods: the slots stay empty", async () => {
  // A phone (headless iOS) with the same folder: not a local host.
  const phone = await headlessOnly(async () => {
    const app = await open("../App.tsx", { storage: storage(), network: base(), modules: folder({ "mods/sidebar.row.trailing/timer.js": TIMER }) } as never);
    await app.waitFor("text:website");
    await new Promise((resolve) => setTimeout(resolve, 300));
    expect(app.shows("id:mod-timer-th_run")).toBe(false);
  });
  if (phone) return;
  // Any other target (the browser, the terminal without a folder): nothing from mods.
  const app = await open("../App.tsx", { storage: storage(), network: base(), ...wide });
  await app.waitFor("id:session-th_run");
  await new Promise((resolve) => setTimeout(resolve, 300));
  expect(app.texts().some((t) => /^\d+:\d\d$/.test(t))).toBe(false);
  await app.press("id:settings");
  await app.waitFor("id:settings-ui");
  expect(app.texts().some((t) => t.startsWith("sidebar.row.trailing/"))).toBe(false);
});
