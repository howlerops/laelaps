// The person's UI folder on a local host (standard §11.1: `sm ui` in a terminal, the desktop
// window): `~/.config/sprite-machine/ui`, or `SM_UI_CONFIG_DIR`, which `sm ui` always sets. The app
// reads it with nsh's fs (nsh.json grants read access to that folder only) and builds the same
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

/** The folder: `SM_UI_CONFIG_DIR`, else `~/.config/sprite-machine/ui`; null where there is no home. */
export function folderPath(): string | null {
  const given = env("SM_UI_CONFIG_DIR").replace(/\/+$/, "");
  if (given) return given;
  try {
    return `${homedir().replace(/\/+$/, "")}/.config/sprite-machine/ui`;
  } catch {
    return null;
  }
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

/** Polls the folder every `ms` (nsh has no watcher) and calls `changed` with the new bundle (null:
 * the folder went away). Returns a function that stops it. */
export function watchFolder(dir: string, last: string | null, changed: (bundle: Bundle | null) => void, ms = 1500, io: FolderIo = nshFs): () => void {
  let seen = last;
  let busy = false;
  const timer = setInterval(() => {
    if (busy) return;
    busy = true;
    void (async () => {
      try {
        const now = await stampOf(dir, io);
        if (now === seen) return;
        const bundle = now === null ? null : await assemble(dir, io);
        seen = bundle ? bundle.stamp : null;
        changed(bundle);
      } finally {
        busy = false;
      }
    })();
  }, ms);
  return () => clearInterval(timer);
}
