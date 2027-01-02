// The Mac app around the screens (APPS-003): this Mac kept connected (`thisMac.ts`) with the program
// the app ships, the icon in the menu bar, and opening at login. Nothing here runs in a browser, in a
// terminal or on a phone: `onMac()` is false there.

import process from "process";
import { effect, platform, signal, Storage } from "nsh";
import { Application, FileDialog, Tray, Window } from "nsh/desktop";
import { checkForUpdate, downloadUpdate, installAndRestart, installOnQuit } from "nsh/updater";
import mark from "./icons/laelaps-menu.svg";
import { hub, request, session } from "./hub";
import { machines } from "./store";
import { type Child, type MacState, thisMac } from "./thisMac";

/** Put there by `scripts/mac-app.sh` before it packages the app (nsh.json's `macos.assets`). */
const PROGRAM = "asset:/mac/laelaps";
/** Kept on this Mac: whether it was connected when the app closed, and the folder tasks work in. */
const KEY = "laelaps.this-mac";

const hasProgram = signal(false);
/** Whether this is the Mac app, with its program in it. */
export const onMac = () => hasProgram();
/** Where tasks on this Mac work; "" is the `Laelaps` folder in the person's home. */
export const macFolder = signal("");

const mac = thisMac({
  start: (args) => process.spawn(PROGRAM, args, { lines: true, stdin: "pipe" }) as unknown as Child,
  run: async (args) => {
    const { code, stdout, stderr } = await process.run(PROGRAM, args);
    return { code: code ?? null, stdout, stderr };
  },
  hub: () => hub(),
  others: (machine) => machines().some((m) => m.machine_id === machine && m.mine === false),
  approve: (code, name) => request("POST", "/v1/devices/approve", { body: { user_code: code, name } }).then(() => {}),
  name: async () => {
    try {
      const said = await process.run("/usr/sbin/scutil", ["--get", "ComputerName"]);
      return said.stdout.trim().slice(0, 64) || "My Mac";
    } catch {
      return "My Mac";
    }
  },
  wait: (ms, then) => {
    const id = setTimeout(then, ms);
    return () => clearTimeout(id);
  },
});

export const macState = mac.state;

const keep = (on: boolean) => Storage.setItem(KEY, JSON.stringify({ on, folder: macFolder() }));

/** The person's press: connects this Mac, adding it the first time. */
export async function connectMac(): Promise<void> {
  await keep(true);
  await mac.connect(macFolder());
}

export async function disconnectMac(): Promise<void> {
  mac.stop();
  await keep(false);
}

/** Another folder for tasks to work in. A connected Mac starts again in it. */
export async function chooseFolder(): Promise<void> {
  const chosen = await FileDialog.openFolder({ title: "Where tasks on this Mac work", buttonLabel: "Use this folder" });
  if (!chosen) return;
  macFolder.set(chosen);
  await keep(mac.wanted());
  if (mac.wanted()) await mac.connect(chosen);
}

/** At the app's start, once the hub and the session are read. */
export async function startMac(): Promise<void> {
  if (!isMac) return;
  try {
    hasProgram.set((await process.run(PROGRAM, ["--version"])).code === 0);
  } catch {
    // `nsh run` and the terminal app ship no program.
  }
  if (!hasProgram()) return;
  let kept: { on?: unknown; folder?: unknown } = {};
  try {
    kept = JSON.parse((await Storage.getItem(KEY)) ?? "{}") ?? {};
  } catch {
    // Not ours: as if nothing was kept.
  }
  if (typeof kept.folder === "string") macFolder.set(kept.folder);
  if (kept.on === true && session()) await mac.resume(macFolder());
}

/** One line on this Mac, for the menu bar and the computer's page. */
export function macLine(state: MacState): string {
  switch (state.at) {
    case "off":
      return "This Mac is not connected";
    case "adding":
      return "Adding this Mac…";
    case "on":
      return "This Mac is connected";
    case "again":
      return "Reconnecting this Mac…";
    case "elsewhere":
      return "Connected by Laelaps in a terminal";
    case "left":
      return state.hub ? "This Mac belongs to another Laelaps" : "This Mac has to be added again";
    case "failed":
      return "This Mac could not connect";
  }
}

export const opensAtLogin = () => Application.launchAtLogin();
export const openAtLogin = (on: boolean) => Application.setLaunchAtLogin(on);

/** The app's one window. Its close button hides it, so this Mac stays connected and what waits is still
 * said; the Dock, the menu bar and a notification bring it back. */
export const MAIN = "main";
export const isMac = platform.os === "macos" && platform.idiom !== "terminal";
export const hideMain = () => void Window.get(MAIN)?.hide();
export function showMain(): void {
  const main = Window.get(MAIN);
  main?.show();
  main?.focus();
}

/** The icon in the menu bar: how this Mac is, and the same switch as on its page. Without the program
 * in the app there is nothing to switch, and no icon. */
export function macBar(): void {
  effect(() => {
    if (!onMac()) return;
    const now = mac.state();
    const busy = now.at !== "off" && now.at !== "left" && now.at !== "failed";
    Tray.set({
      icon: mark,
      tooltip: macLine(now),
      menu: [
        { label: macLine(now), disabled: true },
        busy ? { label: "Disconnect this Mac", onSelect: () => void disconnectMac() } : { label: "Connect this Mac", disabled: !session(), onSelect: () => void connectMac() },
        { type: "separator" },
        { label: "Open Laelaps", onSelect: showMain },
        { role: "quit" },
      ],
    });
  });
}

/** A newer app, found once an hour: downloaded while this one runs, and there after it quits. */
export const newVersion = signal<string | null>(null);
export function keepUpToDate(): () => void {
  const look = async () => {
    try {
      const update = await checkForUpdate();
      if (!update?.canInstall || newVersion() === update.version) return;
      await downloadUpdate();
      await installOnQuit();
      newVersion.set(update.version);
    } catch {
      // No connection, or the release is being put up: the next look finds it.
    }
  };
  void look();
  const id = setInterval(look, 60 * 60 * 1000);
  return () => clearInterval(id);
}
export const restartIntoNew = () => installAndRestart();
