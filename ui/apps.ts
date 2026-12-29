// The apps that cloud tasks built (client-api.md §5.22, APP-003): a copy of one each time its task shows
// it, which opens in the browser for whoever is signed in here, before anything goes live.

import { openUrl } from "nsh";
import { ApiError, request } from "./hub";
import type { Person } from "./ideas";

export type AppView = { id: string; number: number; title: string; files: number; bytes: number; commit: string | null; changed: boolean; by: Person; created_at_ms: number };

/** What a task showed that can still be opened, newest first. */
export async function listApps(thread: string): Promise<AppView[]> {
  return (await request<{ apps?: AppView[] }>("GET", `/v1/threads/${encodeURIComponent(thread)}/apps`))?.apps ?? [];
}

/** Opens one in the browser. Its address is made for this press and works once. Answers what went wrong
 * in words, or "". */
export async function openApp(id: string): Promise<string> {
  let url = "";
  try {
    url = (await request<{ url: string }>("POST", `/v1/apps/${encodeURIComponent(id)}/open`)).url;
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) return "This version isn't kept any more. Open a newer one, or ask for it again in the task.";
    if (error instanceof ApiError && error.code === "no_app_address") return "This Laelaps can't show apps yet.";
    return "Couldn't open it right now. Try again in a moment.";
  }
  try {
    await openUrl(url);
    return "";
  } catch {
    return "The browser didn't open. If it asked about pop-ups, allow them for Laelaps and press again.";
  }
}
