// What records a talk: in a browser its own recorder (`record.*` in ui/web-host.js), in the Mac and
// iPhone apps ours (ui/ext/laelaps-device), which goes on behind another app and with the screen off.
// The same calls for both, and the sound as a Blob either way.

import { host, platform } from "nsh";
import { Recorder } from "laelaps-device";
import { FileDialog } from "nsh/desktop";
import { writeFile } from "fs/promises";

export type Look = { size: number; seconds: number; level: number | null; quiet: boolean; ended: boolean; why: string | null; data: Blob | null; head?: string | null };
type Started = { id: string; type: string; error?: undefined } | { error: string };

/** The app's own recorder, in place of a browser's. */
export const ownMic = () => Recorder.available();

const bytesOf = (base64: string) => Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
/** The most the app's recorder hands over at once. */
const PART = 4 * 1024 * 1024;

const browser = {
  async supported(): Promise<boolean> {
    const said = (await host.call("record.state", {}).catch(() => null)) as { supported?: boolean } | null;
    return !!said?.supported;
  },
  start: () => host.call("record.start", {}, { timeout: 0 }).catch(() => ({ error: "failed" })) as Promise<Started>,
  async look(id: string, from: number, to: number): Promise<Look> {
    const { url, ...now } = (await host.call("record.look", { id, from, to })) as Omit<Look, "data"> & { url: string | null };
    return { ...now, data: url ? await (await fetch(url)).blob() : null };
  },
  stop: (id: string) => host.call("record.stop", { id }, { timeout: 0 }).then(() => {}),
  close: (id: string) => host.call("record.close", { id }, { timeout: 0 }).then(() => {}),
  keep: (id: string, name: string) => host.call("record.keep", { id, name }, { timeout: 0 }).then(() => {}),
};

const own: typeof browser = {
  supported: async () => true,
  async start(): Promise<Started> {
    try {
      return await Recorder.start();
    } catch (error) {
      const why = error instanceof Error ? error.message : String(error);
      return { error: ["denied", "none", "busy"].find((one) => why.includes(one)) ?? "failed" };
    }
  },
  async look(id, from, to) {
    const now = await Recorder.look(id);
    if (!now) throw new Error("no such recording");
    const end = Math.min(to, now.size, from + PART);
    return { ...now, why: now.why ?? null, data: end > from ? new Blob([bytesOf(await Recorder.part(id, from, end))]) : null };
  },
  stop: (id) => Recorder.stop(id),
  close: (id) => Recorder.close(id),
  async keep(id, name) {
    const to = await FileDialog.saveFile({ fileName: name });
    const now = to ? await Recorder.look(id) : null;
    if (!to || !now) return;
    const all: Uint8Array[] = [];
    for (let at = 0; at < now.size; at += PART) all.push(bytesOf(await Recorder.part(id, at, Math.min(at + PART, now.size))));
    await writeFile(to, new Uint8Array(await new Blob(all as BlobPart[]).arrayBuffer()));
  },
};

/** The one this app records with. */
export const mic: typeof browser = {
  supported: () => (ownMic() ? own : browser).supported(),
  start: () => (ownMic() ? own : browser).start(),
  look: (id, from, to) => (ownMic() ? own : browser).look(id, from, to),
  stop: (id) => (ownMic() ? own : browser).stop(id),
  close: (id) => (ownMic() ? own : browser).close(id),
  keep: (id, name) => (ownMic() ? own : browser).keep(id, name),
};

/** Where the person allows the microphone, for what is said when it was refused. */
export const allowIt = () => (!ownMic() ? "Allow it for this site, in most browsers with the icon beside the address," : platform.os === "ios" ? "Allow it in Settings, under Laelaps," : "Allow it in System Settings, under Privacy & Security, then Microphone,");
