// The one status vocabulary (docs/ux/standard.md §3): every list, dot and pill takes its state from
// here, so the hub's thread and presence states map to the same six words everywhere.

import type { Machine, ThreadRow, Workspace } from "./hub";
import { ideaWaits } from "./transcript";

export type Status = "needs_you" | "working" | "idle" | "done" | "failed" | "stopped" | "online" | "offline";

/** The order lists group by. */
export const STATUS_ORDER: Status[] = ["needs_you", "working", "idle", "done", "failed", "offline"];

/** The marks, one meaning each, the same as Teumi's: ✓ done, ✗ failed, ■ stopped, ◐ working, ? waiting
 * for you. Machines are not work, so they only have a dot: filled when online, hollow when not. */

export type StatusInfo = {
  /** What a person reads ("Waiting for you"); also the group heading. */
  label: string;
  /** How the mark is drawn: its glyph, a turning half circle, or a dot. */
  mark: "glyph" | "half" | "filled" | "hollow";
  /** The colour token of the mark. */
  tone: "attention" | "working" | "done" | "muted-foreground" | "destructive" | "subtle";
  /** The words shown beside the row, if any ("Waiting for you"). */
  pill: string | null;
  /** The mark as one character: what a terminal draws. */
  glyph: string;
};

export const STATUS: Record<Status, StatusInfo> = {
  needs_you: { label: "Waiting for you", mark: "glyph", tone: "attention", pill: "Waiting for you", glyph: "?" },
  working: { label: "Working", mark: "half", tone: "working", pill: null, glyph: "◐" },
  idle: { label: "Idle", mark: "hollow", tone: "muted-foreground", pill: null, glyph: "○" },
  done: { label: "Done", mark: "glyph", tone: "done", pill: null, glyph: "✓" },
  failed: { label: "Failed", mark: "glyph", tone: "destructive", pill: null, glyph: "✗" },
  stopped: { label: "Stopped", mark: "glyph", tone: "muted-foreground", pill: null, glyph: "■" },
  online: { label: "Online", mark: "filled", tone: "muted-foreground", pill: null, glyph: "●" },
  offline: { label: "Offline", mark: "hollow", tone: "subtle", pill: null, glyph: "○" },
};

/** Whether it waits for an answer, whoever has to give it. */
const waits = (thread: Pick<ThreadRow, "status" | "pending_interrupts">) => (thread.pending_interrupts ?? []).length > 0 || thread.status === "needs_you" || thread.status === "waiting";

/** A thread's state: an open approval always means it needs you, unless it is somebody else's task:
 * only they can answer there. */
export function threadStatus(thread: Pick<ThreadRow, "status" | "pending_interrupts" | "person">): Status {
  if (waits(thread)) return thread.person ? "idle" : "needs_you";
  switch (thread.status) {
    case "running":
    case "working":
      return "working";
    case "done":
    case "completed":
      return "done";
    case "cancelled":
      return "stopped";
    case "failed":
    case "error":
      return "failed";
    default:
      return "idle";
  }
}

/** A machine's presence: its dot and its word. */
export type Presence = { status: Status; label: string; online: boolean };

export function machinePresence(machine: Pick<Machine, "presence"> | undefined): Presence {
  const state = machine?.presence?.state ?? "unknown";
  if (state === "online") return { status: "online", label: "Online", online: true };
  if (state === "asleep") return { status: "idle", label: "Asleep", online: false };
  return { status: "offline", label: "Offline", online: false };
}

/** What is known of a cloud workspace. `run_state` says only that it was started: it stays `running`
 * while the workspace sleeps, or when its computer is gone. Whether it runs now is what its machine
 * (`machineOf(w.machine_id)`) says, and since when it is away. */
export function workspacePresence(workspace: Pick<Workspace, "run_state"> | undefined, machine: Pick<Machine, "presence" | "capabilities"> | null | undefined, now = Date.now()): Presence {
  const state = workspace?.run_state ?? "";
  if (state === "queued") return { status: "idle", label: "Waiting for room", online: false };
  if (state === "stopped") return { status: "offline", label: "Asleep", online: false };
  if (state === "running" && machine === null) return { status: "offline", label: "Not connected", online: false };
  if (state !== "running" || !machine?.presence) return { status: "offline", label: "Unknown", online: false };
  if (machine.presence.state === "online") return { status: "online", label: "Running", online: true };
  if (machine.presence.state === "asleep") return { status: "offline", label: "Asleep", online: false };
  // A machine that never said hello has no capabilities: nobody has seen it, whatever its `since` says.
  if (!machine.capabilities) return { status: "offline", label: "Not connected yet", online: false };
  const ago = age(machine.presence.since, now);
  return { status: "offline", label: !ago ? "Not seen lately" : ago === "now" ? "Last seen just now" : `Last seen ${ago} ago`, online: false };
}

/** The plain-words line under a row ("Waiting for permission: Allow pnpm db:migrate", "Working"). */
export function statusLine(thread: ThreadRow): string {
  const status = threadStatus(thread);
  if (status === "needs_you") {
    const first = (thread.pending_interrupts ?? [])[0];
    return ideaWaits(first?.title) ?? (first?.title || "Waiting for you");
  }
  if (thread.person) return waits(thread) ? `Waiting for ${thread.person}` : `${STATUS[status].label} · ${thread.person}`;
  return STATUS[status].label;
}

/** "now", "4m", "2h", "3d" (standard §8); "" without a time. */
export function age(iso: string | undefined | null, now = Date.now()): string {
  if (!iso) return "";
  const then = Date.parse(iso);
  if (Number.isNaN(then)) return "";
  const seconds = Math.max(0, Math.round((now - then) / 1000));
  if (seconds < 60) return "now";
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h`;
  return `${Math.floor(hours / 24)}d`;
}

/** A row's time as the person's settings ask (§11 `times`): an age ("4m"), or a clock time ("14:05";
 * the date when it is not today). */
export function rowTime(iso: string | undefined | null, times: "relative" | "absolute", now = Date.now()): string {
  if (times === "relative") return age(iso, now);
  if (!iso) return "";
  const then = new Date(iso);
  if (Number.isNaN(then.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  const today = new Date(now).toDateString() === then.toDateString();
  return today ? `${pad(then.getHours())}:${pad(then.getMinutes())}` : `${then.getFullYear()}-${pad(then.getMonth() + 1)}-${pad(then.getDate())}`;
}

/** Groups threads by state, in STATUS_ORDER, leaving out empty groups. Stopped ones sit with the
 * failed: both ended before they were done. */
export function groupThreads(threads: ThreadRow[]): { status: Status; threads: ThreadRow[] }[] {
  const groups = new Map<Status, ThreadRow[]>();
  for (const thread of threads) {
    const own = threadStatus(thread);
    const status = own === "stopped" ? "failed" : own;
    groups.set(status, [...(groups.get(status) ?? []), thread]);
  }
  return STATUS_ORDER.filter((s) => groups.has(s)).map((status) => ({ status, threads: groups.get(status)! }));
}
