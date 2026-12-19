// The person's UI folder on a local host (standard §11.1: `sm ui` in a terminal, the desktop
// window): `~/.config/laelaps/ui` (the pre-Laelaps `~/.config/sprite-machine/ui` while only that
// one exists), or `LAELAPS_UI_CONFIG_DIR` / `SM_UI_CONFIG_DIR`, which `sm ui` always sets. The app
// reads it with nsh's fs (nsh.json grants read access to those two folders only) and builds the same
// profile document `sm ui push` uploads, by the same rules as the CLI (crates/runner/src/uiconfig/
// files.rs `assemble`):
//
//   settings.json         → settings
//   keys.json             → keys
//   themes/<name>.json    → themes.<name>
//   layouts/<name>.json   → layouts.<name>
//   commands/<name>.json  → commands (each file is {"commands": [...]}, files in name order)
//
// Each file's "$schema" is dropped; only `*.json` files that are not dot files count; everything
// else (AGENTS.md, schema/, defaults/, mods/, .sm-ui-state.json, .sm-ui-backup/) is not part of the
// profile. A file that is not JSON, or a commands file of the wrong shape, is left out and named in
// `problems`. nsh has no file watcher, so `watchFolder` polls the files' modification times.

import * as fs from "fs/promises";
import { homedir } from "os";
import { platform } from "nsh";

/** The three calls the folder needs (nsh's fs/promises; the tests pass their own). */
export type FolderIo = {
  readdir(path: string): Promise<string[]>;
  readFile(path: string, encoding: "utf8"): Promise<string>;
  stat(path: string): Promise<{ size: number; mtimeMs: number }>;
};
const nshFs: FolderIo = { readdir: (p) => fs.readdir(p), readFile: (p) => fs.readFile(p, "utf8"), stat: (p) => fs.stat(p) };

export type Bundle = {
  profile: Record<string, unknown>;
  /** "themes/warm.json is not JSON: …", per file left out. */
  problems: string[];
  /** A fingerprint of what was read (names, sizes and times), to notice changes. */
  stamp: string;
};

/** Hosts where `sm` runs and a folder can be read: the terminal and the desktop windows. */
export const localHost = () => platform.os === "macos" || platform.os === "linux" || platform.os === "windows";

function env(name: string): string {
  try {
    return process.env[name] ?? "";
  } catch {
    return "";
  }
}

/** The folder before the app was Laelaps (UX-006c): still used while it is the only one. */
const LEGACY_DIR = /\/\.config\/sprite-machine\/ui$/;

export type FolderPlace = {
  path: string;
  /** The pre-Laelaps `~/.config/sprite-machine/ui`: the app says once that `laelaps ui migrate`
   * moves it. */
  legacy: boolean;
};

/** The folder: `LAELAPS_UI_CONFIG_DIR` (or the old name, `SM_UI_CONFIG_DIR`), which `sm ui` always
 * sets; else `~/.config/laelaps/ui`, or `~/.config/sprite-machine/ui` while only that one exists;
 * null where there is no home. */
export async function findFolder(io: Pick<FolderIo, "readdir"> = nshFs, given = env("LAELAPS_UI_CONFIG_DIR") || env("SM_UI_CONFIG_DIR"), home?: string): Promise<FolderPlace | null> {
  const chosen = given.replace(/\/+$/, "");
  if (chosen) return { path: chosen, legacy: LEGACY_DIR.test(chosen) };
  let base: string;
  try {
    base = `${(home ?? homedir()).replace(/\/+$/, "")}/.config`;
  } catch {
    return null;
  }
  const fresh = `${base}/laelaps/ui`;
  const old = `${base}/sprite-machine/ui`;
  const there = async (dir: string) => {
    try {
      await io.readdir(dir);
      return true;
    } catch {
      return false;
    }
  };
  if (!(await there(fresh)) && (await there(old))) return { path: old, legacy: true };
  return { path: fresh, legacy: false };
}

const jsonFiles = async (io: FolderIo, dir: string): Promise<string[]> => {
  try {
    const names = await io.readdir(dir);
    return names.filter((n) => n.endsWith(".json") && !n.startsWith(".")).sort();
  } catch {
    return [];
  }
};

const withoutSchema = (value: unknown): unknown => {
  if (value && typeof value === "object" && !Array.isArray(value)) {
    const { $schema: _, ...rest } = value as Record<string, unknown>;
    return rest;
  }
  return value;
};

/** Reads the folder into a profile; null when the folder is not there (or cannot be read at all). */
export async function assemble(dir: string, io: FolderIo = nshFs): Promise<Bundle | null> {
  let top: string[];
  try {
    top = await io.readdir(dir);
  } catch {
    return null;
  }
  const problems: string[] = [];
  const stamps: string[] = [];
  const read = async (rel: string): Promise<unknown> => {
    try {
      const info = await io.stat(`${dir}/${rel}`);
      stamps.push(`${rel}:${info.size}:${info.mtimeMs}`);
      return withoutSchema(JSON.parse(await io.readFile(`${dir}/${rel}`, "utf8")));
    } catch (error) {
      problems.push(`${rel} ${error instanceof SyntaxError ? "is not JSON" : "cannot be read"}: ${error instanceof Error ? error.message : String(error)}`);
      return undefined;
    }
  };
  const profile: Record<string, unknown> = { version: 1 };
  for (const [key, file] of [["settings", "settings.json"], ["keys", "keys.json"]] as const) {
    if (!top.includes(file)) continue;
    const value = await read(file);
    if (value !== undefined) profile[key] = value;
  }
  for (const key of ["themes", "layouts"] as const) {
    if (!top.includes(key)) continue;
    const map: Record<string, unknown> = {};
    for (const name of await jsonFiles(io, `${dir}/${key}`)) {
      const value = await read(`${key}/${name}`);
      if (value !== undefined) map[name.slice(0, -5)] = value;
    }
    profile[key] = map;
  }
  if (top.includes("commands")) {
    const commands: unknown[] = [];
    for (const name of await jsonFiles(io, `${dir}/commands`)) {
      const value = await read(`commands/${name}`);
      if (value === undefined) continue;
      const object = value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : null;
      if (object && Array.isArray(object.commands) && Object.keys(object).every((k) => k === "commands")) commands.push(...object.commands);
      else problems.push(`commands/${name} must be an object with one key, "commands": a list of {"id", "title", "run"}`);
    }
    profile.commands = commands;
  }
  return { profile, problems, stamp: stamps.join("|") };
}

/** The fingerprint alone (names, sizes, times), cheaper than reading every file. */
async function stampOf(dir: string, io: FolderIo): Promise<string | null> {
  let top: string[];
  try {
    top = await io.readdir(dir);
  } catch {
    return null;
  }
  const stamps: string[] = [];
  const add = async (rel: string) => {
    try {
      const info = await io.stat(`${dir}/${rel}`);
      stamps.push(`${rel}:${info.size}:${info.mtimeMs}`);
    } catch {
      // gone between the listing and the stat: the next poll sees it
    }
  };
  for (const file of ["settings.json", "keys.json"]) if (top.includes(file)) await add(file);
  for (const sub of ["themes", "layouts", "commands"]) {
    if (!top.includes(sub)) continue;
    for (const name of await jsonFiles(io, `${dir}/${sub}`)) await add(`${sub}/${name}`);
  }
  return stamps.join("|");
}

/** Polls every `ms` (nsh has no watcher): `stamp` says what is there now (null: nothing), and only
 * when that changes is the whole of it read again and handed to `changed`. */
function poll<T extends { stamp: string }>(
  last: string | null,
  stamp: () => Promise<string | null>,
  read: () => Promise<T | null>,
  changed: (bundle: T | null) => void,
  ms: number,
): () => void {
  let seen = last;
  let busy = false;
  const timer = setInterval(() => {
    if (busy) return;
    busy = true;
    void (async () => {
      try {
        const now = await stamp();
        if (now === seen) return;
        const bundle = now === null ? null : await read();
        seen = bundle ? bundle.stamp : null;
        changed(bundle);
      } finally {
        busy = false;
      }
    })();
  }, ms);
  return () => clearInterval(timer);
}

/** Polls the folder every `ms` (nsh has no watcher) and calls `changed` with the new bundle (null:
 * the folder went away). Returns a function that stops it. */
export function watchFolder(dir: string, last: string | null, changed: (bundle: Bundle | null) => void, ms = 1500, io: FolderIo = nshFs): () => void {
  return poll(last, () => stampOf(dir, io), () => assemble(dir, io), changed, ms);
}

// ---- mods (UX-005, standard §11.4) --------------------------------------------------------------
// `mods/<slot>/<name>.js`, with an optional `mods/<slot>/<name>.json` manifest. Read on the local
// hosts only, never part of the profile (`sm ui push` leaves `mods/` out, the hub refuses a `mods`
// key). Anything else under `mods/` (README.md, `*.js.example`, dot files) is not a mod.

export const MOD_SLOTS = ["sidebar.row.trailing", "session.header.actions", "session.footer", "home.section", "palette.commands"] as const;
export type ModSlot = (typeof MOD_SLOTS)[number];

/** One mod as the folder has it. */
export type ModFile = { slot: ModSlot; name: string; source: string; manifest: unknown };
export type ModsBundle = { mods: ModFile[]; problems: string[]; stamp: string };

const MOD_NAME = /^[a-z0-9][a-z0-9-]{0,39}$/;
/** A mod's source is a small module, not a bundle. */
export const MOD_MAX_BYTES = 64 * 1024;

/** The mod files of one slot folder: `<name>.js` and `<name>.json`, each a [file, name] pair. */
const modFiles = async (io: FolderIo, dir: string, slot: string) => {
  let names: string[];
  try {
    names = await io.readdir(`${dir}/mods/${slot}`);
  } catch {
    return [];
  }
  return names.filter((n) => !n.startsWith(".") && (n.endsWith(".js") || n.endsWith(".json"))).sort();
};

/** Reads `mods/` into the mods it holds; null when there is no `mods/` folder. */
export async function assembleMods(dir: string, io: FolderIo = nshFs): Promise<ModsBundle | null> {
  const stamp = await modsStampOf(dir, io);
  if (stamp === null) return null;
  let slots: string[];
  try {
    slots = await io.readdir(`${dir}/mods`);
  } catch {
    return null;
  }
  const problems: string[] = [];
  const mods: ModFile[] = [];
  for (const slot of slots.filter((s) => !s.startsWith(".")).sort()) {
    const files = await modFiles(io, dir, slot);
    if (!(MOD_SLOTS as readonly string[]).includes(slot)) {
      if (files.length > 0) problems.push(`mods/${slot}/ is not a slot; mods go in ${MOD_SLOTS.map((s) => `mods/${s}/`).join(", ")}`);
      continue;
    }
    for (const file of files.filter((f) => f.endsWith(".js"))) {
      const name = file.slice(0, -3);
      const rel = `mods/${slot}/${file}`;
      if (!MOD_NAME.test(name)) {
        problems.push(`${rel}: a mod's name is lower case letters, digits and -, at most 40`);
        continue;
      }
      try {
        const info = await io.stat(`${dir}/${rel}`);
        if (info.size > MOD_MAX_BYTES) {
          problems.push(`${rel} is ${info.size} bytes; a mod may be at most ${MOD_MAX_BYTES}`);
          continue;
        }
        const source = await io.readFile(`${dir}/${rel}`, "utf8");
        let manifest: unknown = undefined;
        if (files.includes(`${name}.json`)) {
          const mrel = `mods/${slot}/${name}.json`;
          try {
            manifest = JSON.parse(await io.readFile(`${dir}/${mrel}`, "utf8"));
          } catch (error) {
            problems.push(`${mrel} is not JSON: ${error instanceof Error ? error.message : String(error)}`);
            continue;
          }
        }
        mods.push({ slot: slot as ModSlot, name, source, manifest });
      } catch (error) {
        problems.push(`${rel} cannot be read: ${error instanceof Error ? error.message : String(error)}`);
      }
    }
  }
  return { mods, problems, stamp };
}

/** The mods' fingerprint alone (names, sizes, times). */
async function modsStampOf(dir: string, io: FolderIo): Promise<string | null> {
  let slots: string[];
  try {
    slots = await io.readdir(`${dir}/mods`);
  } catch {
    return null;
  }
  const stamps: string[] = [];
  for (const slot of slots.filter((s) => (MOD_SLOTS as readonly string[]).includes(s)).sort()) {
    for (const file of await modFiles(io, dir, slot)) {
      try {
        const info = await io.stat(`${dir}/mods/${slot}/${file}`);
        stamps.push(`mods/${slot}/${file}:${info.size}:${info.mtimeMs}`);
      } catch {
        // gone between the listing and the stat: the next poll sees it
      }
    }
  }
  return stamps.join("|");
}

/** Polls `mods/` as watchFolder polls the profile's files: `changed` gets the mods again when a
 * mod or a manifest is added, saved or removed (null: `mods/` went away). */
export function watchMods(dir: string, last: string | null, changed: (bundle: ModsBundle | null) => void, ms = 1500, io: FolderIo = nshFs): () => void {
  return poll(last, () => modsStampOf(dir, io), () => assembleMods(dir, io), changed, ms);
}
