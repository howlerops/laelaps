// "This Mac": the Mac app keeps this computer connected, in place of `laelaps rc` in a terminal
// window (APPS-002). It ships the `laelaps` program and runs it as `rc --app`, which ends with the app.
//
// The first time, the computer is added by pairing it: `laelaps login` shows a code, and the app, where
// the person is signed in and has just pressed the button, approves that code itself. Nobody types it.
// The code comes straight from the program the app started, never from a link (`screens/Device.tsx`).
//
// The program and the clock come in from outside, so the tests need neither.

import { signal } from "nsh";

/** What one child process does here (`process.spawn`'s, with `lines: true`). */
export type Child = {
  on(event: "stdout" | "stderr", hear: (line: string) => void): unknown;
  on(event: "exit", hear: (end: { code: number | null }) => void): unknown;
  kill(): void;
};
export type Around = {
  /** Starts the shipped program. Throws when this app has none. */
  start(args: string[]): Child;
  /** Runs it to its end. */
  run(args: string[]): Promise<{ code: number | null; stdout: string; stderr: string }>;
  hub(): string | null;
  /** Whether a computer of the hub is somebody else's: they used this Mac before. */
  others(machine: string): boolean;
  approve(code: string, name: string): Promise<void>;
  name(): Promise<string>;
  wait(ms: number, then: () => void): () => void;
};

export type MacState =
  | { at: "off" }
  | { at: "adding" }
  | { at: "on" }
  /** It stopped by itself and is tried again. */
  | { at: "again"; why: string }
  /** A terminal window on this Mac does the same work already. */
  | { at: "elsewhere" }
  /** The hub no longer knows this Mac, or it belongs to another hub: it has to be added again. */
  | { at: "left"; hub: string }
  | { at: "failed"; why: string };

/** Waits between tries, in ms: short at first, then a minute. One that ran for a while starts over. */
const AGAIN = [1_000, 3_000, 10_000, 30_000, 60_000];
const RAN_WELL = 60_000;
/** The last lines kept, to say why it stopped. */
const KEPT = 20;

/** The code in what `laelaps login` prints: alone on its line. */
export const codeIn = (line: string) => /^\s*([A-Z0-9]{4}-[A-Z0-9]{4})\s*$/.exec(line)?.[1] ?? null;
/** The hub this Mac is added to, from `laelaps status`; null when it is added to none. */
export const addedTo = (status: string) => (/^credential:\s*present/m.test(status) ? (/^hub:\s*(\S+)/m.exec(status)?.[1] ?? null) : null);
/** Which computer of the hub this Mac is, from `laelaps status`. */
export const machineIn = (status: string) => /^machine:\s*(\S+)/m.exec(status)?.[1] ?? "";
/** The reason in the last lines of a program that stopped, without its "Error:". */
export function reason(lines: string[]): string {
  const said = lines.map((line) => line.trim()).filter(Boolean);
  const error = said.findLast((line) => /^error:/i.test(line)) ?? said.at(-1) ?? "";
  return error.replace(/^error:\s*/i, "").slice(0, 300);
}

export function thisMac(around: Around, now: () => number = Date.now) {
  const state = signal<MacState>({ at: "off" });
  let wanted = false;
  let dir = "";
  let child: Child | null = null;
  let cancel: (() => void) | null = null;
  let tries = 0;
  /** Each start and stop makes what the one before it still hears count for nothing. */
  let turn = 0;

  const fail = (error: unknown) => state.set({ at: "failed", why: error instanceof Error ? error.message : String(error) });

  /** Adds this Mac to the hub; resolves once the program has its own sign-in stored. */
  const add = async (mine: number): Promise<boolean> => {
    const hub = around.hub();
    if (!hub) throw new Error("Sign in first.");
    state.set({ at: "adding" });
    const name = await around.name();
    if (mine !== turn) return false;
    const said: string[] = [];
    let refused: unknown = null;
    const login = around.start(["login", "--hub", hub, "--yes"]);
    child = login;
    let approved = false;
    const hear = (line: string) => {
      said.push(line);
      if (said.length > KEPT) said.shift();
      const code = codeIn(line);
      if (!code || approved || mine !== turn) return;
      approved = true;
      around.approve(code, name).catch((error) => {
        refused = error;
        login.kill();
      });
    };
    login.on("stdout", hear);
    login.on("stderr", hear);
    const { code } = await new Promise<{ code: number | null }>((done) => login.on("exit", done));
    if (mine !== turn) return false;
    child = null;
    if (refused) throw refused;
    if (code !== 0) throw new Error(reason(said) || "This Mac could not be added.");
    return true;
  };

  const run = (mine: number) => {
    const began = now();
    const said: string[] = [];
    const served = around.start(dir ? ["rc", "--app", "--dir", dir] : ["rc", "--app"]);
    child = served;
    state.set({ at: "on" });
    const hear = (line: string) => {
      said.push(line);
      if (said.length > KEPT) said.shift();
    };
    served.on("stdout", hear);
    served.on("stderr", hear);
    served.on("exit", () => {
      if (mine !== turn) return;
      child = null;
      const why = reason(said);
      if (/another `?sm rc`? is running/.test(why)) {
        state.set({ at: "elsewhere" });
        later(mine, AGAIN.at(-1)!);
        return;
      }
      if (now() - began >= RAN_WELL) tries = 0;
      state.set({ at: "again", why });
      later(mine, AGAIN[Math.min(tries, AGAIN.length - 1)]!);
      tries += 1;
    });
  };

  const later = (mine: number, ms: number) => {
    cancel = around.wait(ms, () => {
      cancel = null;
      if (mine === turn) void begin(mine, false);
    });
  };

  const begin = async (mine: number, mayAdd: boolean) => {
    try {
      const status = await around.run(["status"]);
      if (mine !== turn) return;
      if (status.code !== 0) throw new Error(reason(status.stderr.split("\n")) || "Laelaps on this Mac does not start.");
      const hub = addedTo(status.stdout);
      const added = !!hub && !(hub === around.hub() && around.others(machineIn(status.stdout)));
      if (hub && hub !== around.hub()) {
        // Never moved without a word: a terminal on this Mac may use that hub.
        state.set({ at: "left", hub });
        return;
      }
      if (!added) {
        if (!mayAdd) return state.set({ at: "left", hub: "" });
        if (!(await add(mine))) return;
      }
      if (mine === turn) run(mine);
    } catch (error) {
      if (mine === turn) fail(error);
    }
  };

  const stop = () => {
    wanted = false;
    turn += 1;
    cancel?.();
    cancel = null;
    child?.kill();
    child = null;
    tries = 0;
    state.set({ at: "off" });
  };

  return {
    state,
    wanted: () => wanted,
    /** The person's button: adds this Mac when it is not added yet. `folder`: where tasks work. */
    connect(folder = ""): Promise<void> {
      stop();
      wanted = true;
      dir = folder;
      return begin(turn, true);
    },
    /** At the app's start, for a Mac that was connected when it last closed: adds nothing. */
    resume(folder = ""): Promise<void> {
      stop();
      wanted = true;
      dir = folder;
      return begin(turn, false);
    },
    stop,
  };
}
