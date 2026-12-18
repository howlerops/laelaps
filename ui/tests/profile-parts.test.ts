// The UI profile's own parts (ui/config/profile.ts, ui/config/folder.ts): the folder read into the
// profile `sm ui push` would upload (crates/runner/src/uiconfig/files.rs), each layer's shape check,
// and the contrast guard. Apart from tests/profile.test.tsx, which opens the app: a test file that
// imports the app's modules changes how a terminal host (`--target tui`) routes keys to the app it opens.
import { expect, test } from "nsh/test";
import warm from "../schema/fixtures/valid/warm.json";
import { assemble, type FolderIo, watchFolder } from "../config/folder";
import { commandsOf, contrast, keysOf, layoutOf, settingsOf, unreadable } from "../config/profile";

test("the UI folder is read into the profile `sm ui push` would upload, and watched", async () => {
  const files: Record<string, string> = {
    "/home/ada/.config/sprite-machine/ui/settings.json": JSON.stringify({ $schema: "./schema/settings.json", theme: "warm" }),
    "/home/ada/.config/sprite-machine/ui/themes/warm.json": JSON.stringify(warm.themes.warm),
    "/home/ada/.config/sprite-machine/ui/layouts/main.json": JSON.stringify(warm.layouts.main),
    "/home/ada/.config/sprite-machine/ui/commands/mine.json": JSON.stringify({ commands: warm.commands }),
    "/home/ada/.config/sprite-machine/ui/keys.json": "{ not json",
  };
  const dirs: Record<string, string[]> = {
    "/home/ada/.config/sprite-machine/ui": ["AGENTS.md", "commands", "keys.json", "layouts", "settings.json", "themes"],
    "/home/ada/.config/sprite-machine/ui/themes": ["warm.json"],
    "/home/ada/.config/sprite-machine/ui/layouts": ["main.json"],
    "/home/ada/.config/sprite-machine/ui/commands": ["mine.json", ".hidden.json"],
  };
  let mtime = 1;
  const missing = (path: string) => Object.assign(new Error(`ENOENT: ${path}`), { code: "ENOENT" });
  const io: FolderIo = {
    readdir: async (path) => dirs[path] ?? Promise.reject(missing(path)),
    readFile: async (path) => files[path] ?? Promise.reject(missing(path)),
    stat: async (path) => (path in files ? { size: files[path].length, mtimeMs: mtime } : Promise.reject(missing(path))),
  };
  const dir = "/home/ada/.config/sprite-machine/ui";
  const bundle = await assemble(dir, io);
  expect(bundle?.profile).toEqual({
    version: 1,
    settings: { theme: "warm" },
    themes: { warm: warm.themes.warm },
    layouts: { main: warm.layouts.main },
    commands: warm.commands,
  });
  expect(bundle?.problems.length).toBe(1);
  expect(bundle?.problems[0]).toMatch(/^keys.json is not JSON/);
  // No folder: null (the hub's copy is used).
  expect(await assemble("/home/bob/.config/sprite-machine/ui", io)).toBe(null);
  // A save is seen by the poll.
  const seen: unknown[] = [];
  const stop = watchFolder(dir, bundle!.stamp, (next) => seen.push(next?.profile.keys), 20, io);
  files[`${dir}/keys.json`] = JSON.stringify({ palette: "mod+p" });
  mtime = 2;
  for (let i = 0; i < 50 && seen.length === 0; i += 1) await new Promise((resolve) => setTimeout(resolve, 20));
  stop();
  expect(seen).toEqual([{ palette: "mod+p" }]);
});

// ---- the shape checks and the contrast guard ---------------------------------------------------

test("each layer's shape is checked before it applies", () => {
  expect(settingsOf({ appearance: "light", fontScale: 1.25 }).fontScale).toBe(1.25);
  expect(() => settingsOf({ appearance: "dim" })).toThrow();
  expect(() => settingsOf({ colour: "red" })).toThrow();
  // Sections the app has no screen for yet are skipped; Needs you must stay.
  expect(layoutOf({ sidebar: { sections: [{ id: "pinned" }, { id: "machines" }, { id: "needs-you" }] } }).sidebar?.sections).toEqual([
    { id: "machines", visible: true },
    { id: "needs-you", visible: true },
  ]);
  expect(() => layoutOf({ sidebar: { sections: [{ id: "machines" }] } })).toThrow();
  expect(() => layoutOf({ home: { groups: [{ id: "needs_you", visible: false }] } })).toThrow();
  expect(layoutOf({ session: { meta: ["agent"], approvalSheet: false }, machine: { row: ["title", "age"] } })).toEqual({
    session: { meta: ["agent"], approvalSheet: false },
    machine: { row: ["title", "age"] },
  });
  expect(() => layoutOf({ session: { meta: ["branch"] } })).toThrow();
  expect(keysOf({ palette: "mod+p", "sign-out": null, "command:x": "g n" })).toEqual({ palette: "mod+p", "sign-out": null, "command:x": "g n" });
  expect(() => keysOf({ palette: "Cmd+K" })).toThrow();
  expect(() => keysOf({ palette: "mod+p", search: "mod+p" })).toThrow();
  expect(() => keysOf({ "launch-rockets": "mod+r" })).toThrow();
  expect(commandsOf([{ id: "a", title: "A", run: { sm: ["ui", "check"] } }])).toEqual([{ id: "a", title: "A", run: { sm: ["ui", "check"] } }]);
  expect(() => commandsOf([{ id: "Go", title: "", run: {} }])).toThrow();
});

test("a theme whose focus ring or text would not show is refused", () => {
  expect(contrast("#ffffffff", "#000000ff")).toBeGreaterThan(20.9);
  const theme: Record<string, string> = {
    background: "#0b0c0eff",
    sidebar: "#111215ff",
    raised: "#18191cff",
    foreground: "#f3f3f4ff",
    "muted-foreground": "#8a8e96ff",
    ring: "#5b8cffff",
  };
  expect(unreadable((n) => theme[n])).toBe(null);
  expect(unreadable((n) => ({ ...theme, ring: "#16171aff" })[n] ?? "")).toMatch(/^the focus ring \(ring\) on background/);
  expect(unreadable((n) => ({ ...theme, "muted-foreground": "#333333ff" })[n] ?? "")).toMatch(/^muted-foreground on background/);
});
