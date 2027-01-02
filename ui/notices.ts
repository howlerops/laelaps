// What waits for the person, said by the system while the Mac app is open (APPS-005). A browser and the
// iPhone app get theirs from the hub (push.ts), also when nothing of Laelaps is open; the Mac app sees
// the same list as its screens, so it needs no push service.

import { effect, lifecycle, Notifications, Storage, untracked } from "nsh";
import type { ThreadRow } from "./hub";
import { type Status, threadStatus } from "./status";

const KEY = "laelaps.notices";

/** What is said of a task that came to `status`, or null for nothing. */
export const noticeOf = (status: Status): string | null => (status === "needs_you" ? "Waiting for you" : status === "done" ? "Finished" : status === "failed" ? "Stopped with an error" : null);

/** The tasks whose state is news since `before`. The first look only learns what there is. */
export function news(before: Map<string, Status> | null, now: ThreadRow[]): { id: string; status: Status; row: ThreadRow }[] {
  if (!before) return [];
  return now.flatMap((row) => {
    const status = threadStatus(row);
    const was = before.get(row.thread_id);
    // One that this app never saw at work, such as another device's old ones, is not news when it is over.
    const fresh = was !== status && (status === "needs_you" || was === "working" || was === "needs_you");
    return !row.person && fresh && noticeOf(status) ? [{ id: row.thread_id, status, row }] : [];
  });
}

/** Whether the person wants them; asked of the system when they say so. */
export const wantsNotices = async () => (await Storage.getItem(KEY)) !== "off" && (await Notifications.permission()) === "granted";
export async function askNotices(on: boolean): Promise<boolean> {
  await Storage.setItem(KEY, on ? "on" : "off");
  return on && (await Notifications.requestPermission()) === "granted";
}

/** Says what is new in `rows` while the window is behind others, and opens the task that is pressed. For
 * the whole run of the screen that calls it. */
export function sayNews(rows: () => ThreadRow[], loaded: () => boolean, title: (row: ThreadRow) => string, open: (id: string) => void): () => void {
  let before: Map<string, Status> | null = null;
  const stop = Notifications.on("press", ({ id }) => open(id));
  effect(() => {
    if (!loaded()) return;
    const now = rows();
    const fresh = news(before, now);
    before = new Map(now.map((row) => [row.thread_id, threadStatus(row)]));
    Notifications.setBadge([...before].filter(([, status]) => status === "needs_you").length);
    if (fresh.length === 0 || untracked(lifecycle) === "active") return;
    void wantsNotices().then((yes) => {
      if (yes) for (const { id, status, row } of fresh) void Notifications.show({ id, title: title(row), body: noticeOf(status) ?? "" });
    });
  });
  return stop;
}
