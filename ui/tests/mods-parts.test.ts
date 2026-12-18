// UI mods' own parts (UX-005, ui/config/mods.ts, ui/config/folder.ts): `mods/` read from the folder
// and watched, the manifest check, the shape checks of what a mod returns, and the snapshots mods
// are given. The app with mods: tests/mods.test.tsx; the sandbox itself: crates/mod-sandbox.
import { expect, test } from "nsh/test";
import { assembleMods, type FolderIo, watchMods } from "../config/folder";
import { actionsOf, machineSnapshot, manifestProblem, sectionOf, sessionSnapshot, textOf } from "../config/mods";

const DIR = "/home/ada/.config/sprite-machine/ui";

function folder(files: Record<string, string>) {
  let mtime = 1;
  const missing = (path: string) => Object.assign(new Error(`ENOENT: ${path}`), { code: "ENOENT" });
  const list = (path: string) => {
    const names = new Set<string>();
    for (const file of Object.keys(files)) {
      if (file.startsWith(`${path}/`)) names.add(file.slice(path.length + 1).split("/")[0]);
    }
    return names.size ? [...names] : null;
  };
  const io: FolderIo = {
    readdir: async (path) => list(path) ?? Promise.reject(missing(path)),
    readFile: async (path) => files[path] ?? Promise.reject(missing(path)),
    stat: async (path) => (path in files ? { size: files[path].length, mtimeMs: mtime } : Promise.reject(missing(path))),
  };
  return { io, touch: () => (mtime += 1) };
}

test("mods/ is read slot by slot, with manifests; the rest is not a mod", async () => {
  const { io } = folder({
    [`${DIR}/settings.json`]: "{}",
    [`${DIR}/mods/README.md`]: "# mods",
    [`${DIR}/mods/sidebar.row.trailing/timer.js`]: "export default () => 1;",
    [`${DIR}/mods/sidebar.row.trailing/timer.json`]: '{"permissions": []}',
    [`${DIR}/mods/sidebar.row.trailing/clock.js.example`]: "export default () => 1;",
    [`${DIR}/mods/sidebar.row.trailing/.hidden.js`]: "export default () => 1;",
    [`${DIR}/mods/session.footer/Bad_Name.js`]: "export default () => 1;",
    [`${DIR}/mods/home.section/broken.js`]: "export default () => 1;",
    [`${DIR}/mods/home.section/broken.json`]: "{ nope",
    [`${DIR}/mods/elsewhere/thing.js`]: "export default () => 1;",
  });
  const bundle = await assembleMods(DIR, io);
  expect(bundle?.mods).toEqual([{ slot: "sidebar.row.trailing", name: "timer", source: "export default () => 1;", manifest: { permissions: [] } }]);
  expect(bundle?.problems.length).toBe(3);
  expect(bundle?.problems.some((p) => p.startsWith("mods/elsewhere/ is not a slot"))).toBe(true);
  expect(bundle?.problems.some((p) => p.startsWith("mods/session.footer/Bad_Name.js: a mod's name"))).toBe(true);
  expect(bundle?.problems.some((p) => p.startsWith("mods/home.section/broken.json is not JSON"))).toBe(true);
  // No mods/ folder: null.
  expect(await assembleMods("/home/bob/.config/sprite-machine/ui", io)).toBe(null);
});

test("a saved mod is seen by the poll", async () => {
  const files: Record<string, string> = { [`${DIR}/mods/session.footer/line.js`]: "export default () => 'a';" };
  const { io, touch } = folder(files);
  const first = await assembleMods(DIR, io);
  const seen: string[] = [];
  const stop = watchMods(DIR, first!.stamp, (next) => seen.push(next?.mods[0]?.source ?? "gone"), 20, io);
  files[`${DIR}/mods/session.footer/line.js`] = "export default () => 'b!';";
  touch();
  for (let i = 0; i < 50 && seen.length === 0; i += 1) await new Promise((resolve) => setTimeout(resolve, 20));
  stop();
  expect(seen).toEqual(["export default () => 'b!';"]);
});

test("a manifest may ask for nothing yet", () => {
  expect(manifestProblem(undefined)).toBe(null);
  expect(manifestProblem({ permissions: [] })).toBe(null);
  expect(manifestProblem({ $schema: "x", permissions: [] })).toBe(null);
  expect(manifestProblem({ permissions: ["network"] })).toMatch(/asks for network; mods cannot be given permissions yet/);
  expect(manifestProblem({ permissions: "network" })).toMatch(/must be a list/);
  expect(manifestProblem({ net: true })).toMatch(/no key "net"/);
  expect(manifestProblem([])).toMatch(/must be an object/);
});

test("what a mod returns is checked for its slot's shape", () => {
  expect(textOf("3:05", 16)).toEqual({ text: "3:05", tone: "muted" });
  expect(textOf({ text: "3:05", tone: "working" }, 16)).toEqual({ text: "3:05", tone: "working" });
  expect(textOf(null, 16)).toBe(null);
  expect(textOf("", 16)).toBe(null);
  expect(textOf("a\nb", 16)).toEqual({ text: "a b", tone: "muted" });
  expect(() => textOf("x".repeat(17), 16)).toThrow(/at most 16/);
  expect(() => textOf({ text: "x", tone: "red" }, 16)).toThrow(/tone must be one of/);
  expect(() => textOf({ text: "x", html: "<b>" }, 16)).toThrow(/no key "html"/);
  expect(() => textOf(42, 16)).toThrow(/string or \{text, tone\}/);

  expect(actionsOf(null, 3, 24)).toEqual([]);
  expect(actionsOf([{ label: "Run tests", action: { prompt: "run the tests" } }], 3, 24)).toEqual([{ label: "Run tests", action: { prompt: "run the tests" } }]);
  expect(actionsOf([{ label: "Settings", action: { command: "settings" } }], 3, 24)).toEqual([{ label: "Settings", action: { command: "settings" } }]);
  expect(() => actionsOf([{ label: "x", action: { sm: ["ui", "reset"] } }], 3, 24)).toThrow(/action must be/);
  expect(() => actionsOf([{ label: "x", action: { prompt: "p", command: "c" } }], 3, 24)).toThrow(/action must be/);
  expect(() => actionsOf(new Array(4).fill({ label: "x", action: { prompt: "p" } }), 3, 24)).toThrow(/at most 3/);
  expect(() => actionsOf({ label: "x" }, 3, 24)).toThrow(/a list/);

  expect(sectionOf({ title: "Counts", rows: ["2 sessions", { text: "1 failed", tone: "danger" }] })).toEqual({
    title: "Counts",
    rows: [
      { text: "2 sessions", tone: "muted" },
      { text: "1 failed", tone: "danger" },
    ],
  });
  expect(() => sectionOf({ title: "", rows: [] })).toThrow(/title/);
  expect(() => sectionOf({ title: "x", rows: new Array(11).fill("r") })).toThrow(/at most 10/);
});

test("mods are given plain snapshots", () => {
  const now = Date.parse("2026-12-18T10:00:00Z");
  const running = { thread_id: "th_a", title: "website", machine_id: "m_1", status: "running", updated_at: "2026-12-18T09:58:00Z" };
  expect(sessionSnapshot(running, now)).toEqual({
    id: "th_a",
    title: "website",
    status: "working",
    machine: "m_1",
    startedAt: Date.parse("2026-12-18T09:58:00Z"),
    lastEventAt: Date.parse("2026-12-18T09:58:00Z"),
  });
  // Later events keep the time it started working; a new status starts again.
  expect(sessionSnapshot({ ...running, updated_at: "2026-12-18T09:59:30Z" }, now).startedAt).toBe(Date.parse("2026-12-18T09:58:00Z"));
  expect(sessionSnapshot({ ...running, status: "done", updated_at: "2026-12-18T09:59:50Z" }, now).startedAt).toBe(Date.parse("2026-12-18T09:59:50Z"));
  expect(machineSnapshot({ machine_id: "m_1", name: "laptop", presence: { state: "asleep" } } as never)).toEqual({ id: "m_1", name: "laptop", presence: "asleep" });
  expect(machineSnapshot(undefined, "m_2")).toEqual({ id: "m_2", name: "m_2", presence: "offline" });
});
