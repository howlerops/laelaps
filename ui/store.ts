// What the signed-in screens share: the route, the machines and threads polled from the hub, and
// the note about the last answer to an approval.

import { signal } from "nsh";
import { ApiError, type Machine, request, type TerminalProgram, type ThreadRow } from "./hub";

export type Route =
  | { name: "home" }
  | { name: "signin"; token: string }
  | { name: "github"; params: string }
  | { name: "device"; code: string }
  | { name: "thread"; id: string }
  | { name: "machine"; id: string }
  | { name: "members" }
  | { name: "settings" }
  | { name: "workspaces" }
  | { name: "new-workspace" }
  | { name: "workspace"; id: string }
  // `back`: where the terminal returns to, its workspace's page unless it was opened from New
  // workspace's sign-ins (M7-012c).
  | { name: "terminal"; id: string; program: TerminalProgram; back?: "new-workspace" };

export const route = signal<Route>({ name: "home" });

/** What became of the last answer to an approval; kept after the approval leaves the list. */
export const answered = signal("");

export const go = (next: Route) => {
  answered.set("");
  route.set(next);
};

/** A note for a workspace's page from the screen that sent the person there ("Queued: next in
 * line."), shown once on that workspace. */
export const workspaceNote = signal<{ id: string; text: string } | null>(null);

export const machines = signal<Machine[]>([]);
export const threads = signal<ThreadRow[]>([]);
export const listError = signal("");
/** The first poll answered (or failed): lists can say "No sessions yet." rather than flash it. */
export const loaded = signal(false);

export async function refresh(): Promise<void> {
  try {
    const [m, t] = await Promise.all([
      request<{ machines: Machine[] }>("GET", "/v1/machines"),
      request<{ threads: ThreadRow[] }>("GET", "/v1/threads"),
    ]);
    // Online machines first, then by name, so the sidebar and the phone list read the same.
    const rankOf = (x: Machine) => (x.presence?.state === "online" ? 0 : x.presence?.state === "asleep" ? 1 : 2);
    machines.set([...(m?.machines ?? [])].sort((a, b) => rankOf(a) - rankOf(b) || a.name.localeCompare(b.name)));
    threads.set(t?.threads ?? []);
    listError.set("");
    loaded.set(true);
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) return;
    listError.set("Could not reach the hub. Retrying…");
  }
}

export const machineOf = (id: string) => machines().find((m) => m.machine_id === id);
export const machineName = (id: string) => machineOf(id)?.name ?? id;
export const titleOf = (t: ThreadRow) => t.title || t.thread_id;
