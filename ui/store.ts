// What the signed-in screens share: the route, the machines and threads polled from the hub, and
// the note about the last answer to an approval.

import { computed, signal, Storage } from "nsh";
import { ApiError, getSignins, listWorkspaces, type Machine, ownWorkspaces, request, session, signinHome, type Signins, type TerminalProgram, type ThreadRow, type Workspace } from "./hub";
import { threadStatus } from "./status";

export type Route =
  | { name: "home" }
  | { name: "signin"; token: string }
  | { name: "github"; params: string }
  // `from`: the page it was opened over, which stays behind it and comes back after it.
  | { name: "device"; code: string; from?: Route }
  | { name: "thread"; id: string }
  | { name: "machine"; id: string }
  | { name: "members" }
  // Settings > Repositories: each repository's CI-file switch (M1A-017e).
  | { name: "repos" }
  | { name: "settings" }
  // The decisions, plans and ideas kept per project (screens/Context).
  | { name: "context" }
  // The ideas and one of them (screens/Ideas, Idea); `fresh`: just started, so it opens on the conversation.
  // `ask`: back in the conversation about it.
  | { name: "ideas" }
  | { name: "idea"; id: string; fresh?: boolean; ask?: boolean }
  | { name: "workspaces" }
  // The first visit's steps, and Your computer: the sign-ins every task starts with.
  | { name: "setup" }
  | { name: "computer" }
  | { name: "new-workspace" }
  | { name: "starting" }
  | { name: "workspace"; id: string }
  // `back`: where the terminal returns to, its workspace's page unless it was opened from a page's
  // sign-ins (M7-012c).
  | { name: "terminal"; id: string; program: TerminalProgram; back?: SigninBack };
/** The pages whose sign-ins open the terminal and take the person back. */
export type SigninBack = "new-workspace" | "starting" | "setup" | "computer" | { idea: string } | { thread: string };
export const signinBack = (back: SigninBack): Route => (typeof back !== "object" ? { name: back } : "thread" in back ? { name: "thread", id: back.thread } : { name: "idea", id: back.idea, ask: true });

const HOME: Route = { name: "home" };
export const route = signal<Route>(HOME);

/** Whether the person may make and start cloud work (the hub checks it again). */
export const isAdmin = () => ["admin", "owner"].includes(session()?.role ?? "");
/** Whether the person may change what is here, and not only look (the hub checks it again). */
export const mayWrite = () => (session()?.role ?? "viewer") !== "viewer";
/** The org's owner: everything runs on their account, so they may delete anyone's copy (Dec 30). */
export const isOrgOwner = () => session()?.role === "owner";

/** What became of the last answer to an approval; kept after the approval leaves the list. */
export const answered = signal("");

export const go = (next: Route) => {
  answered.set("");
  const now = route();
  if (next.name === "device" && !next.from) route.set({ ...next, from: now.name === "device" ? now.from : now });
  else route.set(next);
};

/** The page to show: under Add a computer, the one it was opened over, untouched. */
export const page = computed((): Route => {
  const now = route();
  return now.name === "device" ? (now.from ?? HOME) : now;
});

/** A note for a workspace's page from the screen that sent the person there ("Queued: next in
 * line."), shown once on that workspace. */
export const workspaceNote = signal<{ id: string; text: string } | null>(null);

export const machines = signal<Machine[]>([]);
export const threads = signal<ThreadRow[]>([]);
/** The org's cloud workspaces, for their names: read when a machine is one of them. */
export const cloud = signal<Workspace[]>([]);
/** Everyone here by their id, for whose task one is: read when a task turns out to be somebody else's. */
const people = signal<Record<string, string>>({});
/** Whose place a machine is, when it is somebody else's: they alone work there. "" for yours, and while
 * it isn't known. */
export function personAt(machineId: string): string {
  const m = machineOf(machineId);
  if (m?.mine === false) return m.person || "someone else";
  const owner = workspaceOf(machineId)?.owner_user_id;
  const me = session()?.user?.id;
  return owner && me && owner !== me ? people()[owner] || "someone else" : "";
}
/** Your own computers: not the cloud's, and nobody else's. */
export const ownComputers = () => machines().filter((m) => !isCloudId(m.machine_id) && m.mine !== false);
async function namePeople(): Promise<void> {
  const me = session()?.user?.id;
  if (!cloud().some((w) => w.owner_user_id && w.owner_user_id !== me && !people()[w.owner_user_id])) return;
  try {
    const { members } = await request<{ members: { user_id: string; display_name?: string }[] }>("GET", "/v1/members");
    // One who left keeps no name here, and isn't asked for again.
    const gone = cloud().map((w) => [w.owner_user_id ?? "", "someone else"] as const);
    people.set({ ...Object.fromEntries(gone), ...Object.fromEntries(members.map((m) => [m.user_id, m.display_name || "someone else"])) });
  } catch {
    // The names come with the next poll.
  }
}
/** The rows with whose task each is. */
const whose = (rows: ThreadRow[]) => rows.map((t) => ({ ...t, person: personAt(t.machine_id) || undefined }));
export const listError = signal("");
/** The first poll answered (or failed): lists can say "No sessions yet." rather than flash it. */
export const loaded = signal(false);
/** When the lists last came back, for "this list is from 2 minutes ago". */
export const listedAt = signal(0);

export async function refresh(): Promise<void> {
  try {
    const [m, t] = await Promise.all([
      request<{ machines: Machine[] }>("GET", "/v1/machines"),
      request<{ threads: ThreadRow[] }>("GET", "/v1/threads"),
    ]);
    // Online machines first, then by name, so the sidebar and the phone list read the same.
    const rankOf = (x: Machine) => (x.presence?.state === "online" ? 0 : x.presence?.state === "asleep" ? 1 : 2);
    machines.set([...(m?.machines ?? [])].sort((a, b) => rankOf(a) - rankOf(b) || a.name.localeCompare(b.name)));
    threads.set(whose(t?.threads ?? []));
    if (machines().some((x) => isCloud(x) && !workspaceOf(x.machine_id))) void refreshCloud();
    listError.set("");
    listedAt.set(Date.now());
    loaded.set(true);
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) return;
    listError.set("Can't reach Laelaps right now. Trying again");
  }
}

/** The workspace whose sign-in this device last copied, offered first next time. */
export const LAST_LOGIN_KEY = "laelaps.workspaces.login_from";
const SKIP_KEY = "laelaps.setup";

/** Your computer: the workspace that keeps your sign-ins ("" while there is none) and which it
 * holds; null until it has been read. */
export const computer = signal<{ id: string; signins: Pick<Signins, "claude" | "chatgpt"> } | null>(null);
/** Reading it failed: the app goes on without it. */
export const computerUnread = signal(false);
/** "Skip for now" on the first visit, kept on this device. */
export const setupSkipped = signal(false);
export const skipSetup = (): void => {
  setupSkipped.set(true);
  void Storage.setItem(SKIP_KEY, "skipped").catch(() => {});
};

let reading: Promise<void> | null = null;
/** Finds your computer and reads its sign-ins; any other workspace of yours that keeps some counts too. */
export function loadComputer(): Promise<void> {
  const read: Promise<void> = readComputer().finally(() => {
    if (reading === read) reading = null;
  });
  reading = read;
  return read;
}
/** Your computer, waiting for the read on its way (or a new one) while it isn't known; null when it
 * can't be read. */
export async function knownComputer() {
  if (!computer()) await (reading ?? loadComputer());
  return computer();
}
async function readComputer(): Promise<void> {
  // Another person may have signed in here since.
  computer.set(null);
  computerUnread.set(false);
  if (!isAdmin()) return;
  try {
    setupSkipped.set((await Storage.getItem(SKIP_KEY)) === "skipped");
    const [list, last] = await Promise.all([listWorkspaces(), Storage.getItem(LAST_LOGIN_KEY)]);
    cloud.set(list);
    const me = session()?.user?.id ?? null;
    const home = signinHome(list, me, last, {});
    const ids = [home, ...ownWorkspaces(list, me).map((w) => w.workspace_id)].filter((id, i, all) => id && all.indexOf(id) === i).slice(0, 12);
    let held: Signins | null = null;
    let id = home;
    for (const each of ids) {
      const read = await getSignins(each);
      if (each === home) held = read;
      if (read.claude || read.chatgpt) {
        id = each;
        held = read;
        break;
      }
    }
    computer.set({ id, signins: held ?? { claude: false, chatgpt: false } });
  } catch {
    computerUnread.set(true);
  }
}
/** The first visit: nothing is signed in for cloud work, and no computer of the person's own is here. */
export const setupNeeded = () => {
  const mine = computer();
  return isAdmin() && loaded() && !!mine && !mine.signins.claude && !mine.signins.chatgpt && !setupSkipped() && ownComputers().length === 0;
};

/** Reads the cloud workspaces again; a failure keeps the names there are. */
export async function refreshCloud(): Promise<void> {
  try {
    cloud.set(await listWorkspaces());
    await namePeople();
    threads.set(whose(threads()));
  } catch {
    // The names stay as they were; the next poll asks again.
  }
}

export const machineOf = (id: string) => machines().find((m) => m.machine_id === id);
/** The hub enrols a workspace's machine as "sandbox ws_…": a name for the hub, not for a person. */
const isCloud = (m: Pick<Machine, "name">) => /^sandbox ws_/.test(m.name);
/** The hub's id for a cloud workspace's machine (`sandbox_machine_id`): it stays on its tasks after the
 * workspace is archived and the machine is gone. */
const CLOUD_ID = /^mch_ws_/;
/** Whether a machine is a cloud workspace's. */
export const isCloudId = (id: string) => {
  const m = machineOf(id);
  return CLOUD_ID.test(id) || !!workspaceOf(id) || (!!m && isCloud(m));
};
const gone = signal<string[]>([]);
const asked = new Set<string>();
/** A task's cloud copy was archived: nothing it is sent can run any more. */
export const isGone = (id: string) => gone().includes(id) && !workspaceOf(id);
/** Finds out, once, whether a task's copy is gone. A copy is made before its task, so a list asked for
 * after the task was seen has it; the one read before may only be too old for a new copy. */
export async function lookForCopy(id: string): Promise<void> {
  if (!CLOUD_ID.test(id) || workspaceOf(id) || asked.has(id)) return;
  asked.add(id);
  try {
    const list = await listWorkspaces();
    cloud.set(list);
    if (!list.some((w) => w.machine_id === id)) gone.set([...gone(), id]);
  } catch {
    asked.delete(id);
  }
}
/** A machine as far as it is known: null when the hub has none by that id, undefined until it was asked. */
export const machineKnown = (id: string): Machine | null | undefined => machineOf(id) ?? (loaded() ? null : undefined);
export const workspaceOf = (machineId: string) => cloud().find((w) => w.machine_id === machineId);
/** Where a task works, for its row: the repo of cloud work, else the computer's name. */
export const placeOf = (id: string) => {
  const repo = workspaceOf(id)?.repos?.[0];
  return repo ? repo.dir || repo.repo.split("/").at(-1)! : machineName(id);
};
/** What a person calls a machine: its own name, or its workspace's when it is a cloud one. */
export const machineName = (id: string) => {
  const m = machineOf(id);
  if (CLOUD_ID.test(id) && !workspaceOf(id)) return isGone(id) ? "A copy that is gone" : "Cloud";
  if (!m) return id;
  return isCloud(m) ? (workspaceOf(id)?.name ?? "Cloud") : m.name;
};
/** A task on the test model (M7-017) says so in its title wherever it is listed. */
export const titleOf = (t: ThreadRow) => `${workspaceOf(t.machine_id)?.test_model ? "Test model · " : ""}${t.idea?.title || t.title || t.thread_id}`;
/** What the lists of tasks name. An idea's page has all its conversations, so of those only the newest
 * is here, and an older one while it still works or waits for an answer. */
export const listed = () => threads().filter((t) => !t.idea || t.idea.now || ["needs_you", "working"].includes(threadStatus(t)));
/** Opens a task from a list. The conversation about an idea opens beside its page. */
export const openTask = (t: ThreadRow) => go(t.idea?.now ? { name: "idea", id: t.idea.id, ask: true } : { name: "thread", id: t.thread_id });
