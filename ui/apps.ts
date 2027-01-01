// The apps that cloud tasks built (client-api.md §5.22, APP-003): a copy of one each time its task shows
// it, which opens in the browser for whoever is signed in here, before anything goes live.

import { openUrl } from "nsh";
import { ApiError, request } from "./hub";
import type { Person } from "./ideas";
import { sentence } from "./pulls";

/** `app` is which app it is a copy of: the same folder of the same repo, over all tasks. `server`: it has one
 * of its own (APP-008), which older hubs don't say. */
export type AppView = { id: string; number: number; app: string; title: string; files: number; bytes: number; commit: string | null; changed: boolean; server?: boolean; by: Person; created_at_ms: number };

/** An app on the internet: which version is there, since when, and what Undo would put there. */
export type LiveApp = {
  id: string;
  title: string;
  url: string;
  /** `none`: it never got there; `off`: it was there; `checking`: sent, and its page is looked at. `asked`:
   * it waits for a second person's yes (APP-007), and has nothing but `asked` yet. */
  state: "none" | "asked" | "sending" | "checking" | "live" | "off";
  version: number | null;
  view_id: string | null;
  by: string | null;
  at_ms: number | null;
  late: boolean;
  /** `checking`, and the address had nothing on it until now: it takes two minutes to open for everyone. */
  new_address?: boolean;
  undo: { version: number; at_ms: number } | null;
  /** Why the last try didn't get there. */
  failed: string | null;
  /** Its address asks for a sign-in, so only the people on that list get in. Always so with `server`:
   * it has one or had one, and keeps what they save (APP-009). Older hubs say neither. */
  closed?: boolean;
  /** It was shut, and isn't seen to be yet: until then `closed` is false. */
  closing?: boolean;
  server?: boolean;
  /** Whether what people saved in it is there still, and who wants that deleted (APP-010). */
  kept?: boolean;
  /** While that is being deleted it is `sending`, and off the internet. */
  wiping?: boolean;
  wipe?: { by: Person; at_ms: number } | null;
  /** Also beside what is live: the first version of it that keeps things takes a second yes. */
  asked?: { view_id: string; number: number; title: string; server?: boolean; by: Person; at_ms: number };
};
/** `live` by `AppView.app`. `choose`: who can open an app of files alone is a choice here (APP-010). */
export type Shown = { apps: AppView[]; live: Record<string, LiveApp | null>; can: boolean; choose: boolean };

/** What a task showed that can still be opened, newest first, and how each app stands on the internet. */
export async function listApps(thread: string): Promise<Shown> {
  const found = await request<{ apps?: AppView[]; live?: Shown["live"] | null; can_go_live?: boolean; can_choose?: boolean }>("GET", `/v1/threads/${encodeURIComponent(thread)}/apps`);
  return { apps: found?.apps ?? [], live: found?.live ?? {}, can: found?.can_go_live === true, choose: found?.can_choose === true };
}

/** Every app of the org that was put on the internet, also of tasks that were deleted. */
export async function listLive(): Promise<LiveApp[]> {
  return (await request<{ apps?: LiveApp[] }>("GET", "/v1/live"))?.apps ?? [];
}

/** Puts a version on the internet in place of what the person saw there: for anybody with the address, or
 * `shut`, for the people who sign in, as with a server of its own. */
export const putLive = (view: string, shut: boolean, live: LiveApp | null) =>
  request<LiveApp>("POST", `/v1/apps/${encodeURIComponent(view)}/live`, { body: { [shut ? "signed_in" : "public"]: true, instead_of: isThere(live) ? live!.version : null, ...(isThere(live) && live!.closed ? { was_closed: true } : {}) } });
/** Takes back what waits for a yes, or says no to it. */
export const declineLive = (view: string) => request<null>("DELETE", `/v1/apps/${encodeURIComponent(view)}/live`);
export const undoLive = (app: LiveApp) => request<LiveApp>("POST", `/v1/live/${encodeURIComponent(app.id)}/undo`, { body: { to: app.undo?.version } });
export const takeOff = (app: LiveApp) => request<LiveApp>("POST", `/v1/live/${encodeURIComponent(app.id)}/off`, { body: {} });

/** Lets everyone into a live app, or only the people here. */
export const turnDoor = (app: LiveApp, everyone: boolean) => request<LiveApp>("POST", `/v1/live/${encodeURIComponent(app.id)}/door`, { body: { everyone, instead_of: app.version } });
/** Deletes what people saved in an app that is off the internet, or with `false` takes the ask for it back. */
export const wipeSaved = (app: LiveApp, yes: boolean) => request<LiveApp>("POST", `/v1/live/${encodeURIComponent(app.id)}/wipe`, { body: { yes } });

/** How Cloudflare's list of who can open live apps stands to the members here (APP-010). `managed`: Laelaps
 * may change it. */
export type PeopleList = { set_up: boolean; managed: boolean; in_step: boolean; words: string | null };
export const peopleList = (anew = false) => request<PeopleList>(anew ? "POST" : "GET", "/v1/live/people");
export const setAppsEmail = (user: string, email: string) => request("PUT", `/v1/members/${encodeURIComponent(user)}/email`, { body: { email: email.trim() || null } });

/** Whether its address answers, as far as the hub knows. */
export const isThere = (live: LiveApp | null) => live?.state === "live" || live?.state === "checking" || (live?.state === "sending" && live.version !== null && !live.wiping);

/** What went wrong with one of these presses, in words. */
export function liveFailure(error: unknown): string {
  if (error instanceof ApiError && ["private", "changed", "busy", "already_live", "no_name", "cloudflare", "nothing_before", "not_live", "no_sign_in", "door_new", "open_to_all", "sign_in_changed", "no_gate", "keeps", "still_live", "nothing_kept"].includes(error.code)) {
    return sentence(error.message);
  }
  if (error instanceof ApiError && error.status === 403) return "You can look at this Laelaps, but not put apps live.";
  if (error instanceof ApiError && error.status === 404) return "This version isn't kept any more. Ask for it again in the task.";
  return "No answer came. It may have gone through: this looks again by itself.";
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
