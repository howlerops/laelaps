// The room of an idea's page (IDEA-044): the socket to it, and what a person typed that isn't there yet.
// The words themselves are sharedPage.ts. Where a Laelaps has no room, or it can't be reached at first,
// `state` is "off" and the page is written the way it was before (screens/Idea.tsx, Writer).

import { cleanup, computed, signal, untracked } from "nsh";
import { ApiError, newId, request, socketUrl } from "./hub";
import { getVersion, listVersions, liveDrafts } from "./ideas";
import { type Other, SharedPage } from "./sharedPage";
import { type Change, transform, typed } from "./together";

/** So long before the socket is opened again: longer each time it fails, up to the second. */
const AGAIN_MS = 1500;
const AGAIN_MOST_MS = 30_000;
const PING_MS = 25_000;
/** A socket that answers no ping for so long is dead, though nobody closed it: a phone that changed networks. */
const DEAD_MS = 60_000;
/** So long the first answer may take before the page is written the old way. */
const FIRST_MS = 6000;
/** Words that wait longer than this for the room are kept on the device. */
const KEEP_MS = 1000;
/** So long the last words may take on their way out. */
const LAST_MS = 5000;

type State = "connecting" | "live" | "off";

/** The page of an idea with everybody on it, for as long as the component that called this is there. */
export function livePage(id: string) {
  const state = signal<State>("connecting");
  /** Counts up with every change of the page: whoever reads the page reads this first. */
  const tick = signal(0);
  const window = newId("w").replace(/[^A-Za-z0-9]/g, "").slice(0, 32);
  const lefts = liveDrafts(id);
  const path = (rest: string) => `/v1/ideas/${encodeURIComponent(id)}${rest}`;
  let socket: WebSocket | null = null;
  let retry: ReturnType<typeof setTimeout> | null = null;
  let stopped = false;
  /** Something is on the device: what this window took up, too. */
  let kept = false;
  let since = 0;
  let heardAt = 0;
  let failed = 0;
  const page = new SharedPage(
    (said) => socket?.send(JSON.stringify(said)),
    () => tick.set(untracked(tick) + 1),
  );

  const again = () => {
    // Not waited for: a dead line closes when it likes.
    const old = socket;
    socket = null;
    old?.close();
    page.away();
    if (stopped) return;
    if (untracked(state) === "live") state.set("connecting");
    if (untracked(state) !== "off") retry = setTimeout(() => void open(), Math.min(AGAIN_MS * 2 ** failed++, AGAIN_MOST_MS));
  };
  const open = async () => {
    if (stopped) return;
    try {
      const { ticket } = await request<{ ticket: string }>("POST", path("/live-ticket"), { body: {} });
      if (stopped) return;
      const before = page.before;
      const back = before ? `&room=${encodeURIComponent(before.room)}&rev=${before.rev}` : "";
      const ws = new WebSocket(socketUrl(path(`/live?ticket=${encodeURIComponent(ticket)}&window=${window}${back}`)));
      socket = ws;
      heardAt = Date.now();
      ws.onmessage = (event: { data: unknown }) => {
        if (socket !== ws || typeof event.data !== "string") return;
        heardAt = Date.now();
        const said = JSON.parse(event.data) as { t: string };
        try {
          page.hear(said);
        } catch {
          // A message is missing. Open again and get what was missed.
          return again();
        }
        if (said.t === "page") failed = 0;
        if (said.t === "page" && !stopped) void first();
      };
      ws.onclose = () => socket === ws && again();
    } catch (error) {
      if (stopped) return;
      // No room here, or no such idea; the page itself says which.
      const none = error instanceof ApiError && error.status !== 401 && error.status !== 429;
      if (none && (error.status === 404 || !page.ready)) state.set("off");
      else again();
    }
  };
  /** The page is here: what was left on this device goes in beside it. */
  let had = false;
  const first = async () => {
    if (!had) {
      had = true;
      const left = await lefts.take();
      if (stopped) return;
      if (left) {
        kept = true;
        if (page.writes) putIn(left.from, left.body);
      }
    }
    state.set("live");
  };
  /** Puts in what I wrote over other words than the page has now. */
  const putIn = (before: string, now: string) => {
    // The page has one kind of line end (crates/page-worker, room.rs).
    const [from, body] = [before, now].map((text) => text.replace(/\r\n?/g, "\n"));
    const mine: Change = typed(from, body);
    page.putIn(transform(typed(from, page.text), mine)[1]);
  };
  void open();
  const late = setTimeout(() => {
    if (page.ready || untracked(state) !== "connecting") return;
    state.set("off");
    again();
  }, FIRST_MS);
  const beat = setInterval(() => {
    if (socket && Date.now() - heardAt > DEAD_MS) return again();
    try {
      socket?.send('{"t":"ping"}');
    } catch {
      // It is closing: `onclose` opens it again.
    }
  }, PING_MS);
  const keeper = setInterval(() => {
    if (!page.pending) {
      since = 0;
      if (kept) void lefts.keep(null);
      kept = false;
    } else if (since === 0) since = Date.now();
    else {
      kept = true;
      void lefts.keep(page.left);
    }
  }, KEEP_MS);
  cleanup(() => {
    clearTimeout(late);
    clearInterval(beat);
    clearInterval(keeper);
    if (retry) clearTimeout(retry);
    stopped = true;
    page.stand(null);
    if (page.pending) void lefts.keep(page.left);
    // What was just typed goes first; the socket is this window's a moment longer.
    const until = Date.now() + LAST_MS;
    const last = () => {
      if (page.pending && socket && Date.now() < until) return void setTimeout(last, 100);
      if (!page.pending && kept) void lefts.keep(null);
      socket?.close();
      socket = null;
    };
    kept ||= page.pending;
    last();
  });

  const read = <T,>(what: (page: SharedPage) => T) => computed(() => (tick(), what(page)));
  return {
    page,
    state,
    text: read((p) => p.text),
    title: read((p) => p.title),
    version: read((p) => p.version),
    saved: read((p) => p.saved),
    writes: read((p) => p.writes),
    tooLong: read((p) => p.tooLong),
    others: read((p) => p.others),
    /** Words typed in the old box over version `base`, which were never saved. */
    putInOver: async (base: number, body: string): Promise<boolean> => {
      const from = (await listVersions(id)).find((v) => v.number === base && !v.deleted);
      if (!from) return false;
      putIn((await getVersion(id, from.id)).body ?? "", body);
      return true;
    },
  };
}
export type LivePage = ReturnType<typeof livePage>;

/** The others as people, once each: one may have the page open twice. */
export function peopleHere(others: Other[], me: string | undefined): { id: string; name: string; at: number | null }[] {
  const here = new Map<string, { id: string; name: string; at: number | null }>();
  for (const o of others) {
    const had = here.get(o.id);
    const at = o.at ? o.at[1] : null;
    if (!had) here.set(o.id, { id: o.id, name: o.id === me ? "You, in another window" : o.name || "Someone", at });
    else if (at !== null) had.at = at;
  }
  return [...here.values()];
}

/** The heading that a place in the page is under, or "" before the first one. */
export function headingAt(text: string, at: number): string {
  const lines = text.slice(0, Math.max(0, text.indexOf("\n", at) < 0 ? text.length : text.indexOf("\n", at))).split("\n");
  for (let i = lines.length - 1; i >= 0; i--) {
    const heading = /^#{1,6}\s+(.*\S)/.exec(lines[i]);
    if (heading) return heading[1].replace(/[*_`#]/g, "").trim();
  }
  return "";
}

/** "Kim is writing under Who", "Sam is here". */
export const whereabouts = (one: { name: string; at: number | null }, text: string): string => {
  const [is, name] = one.name.startsWith("You,") ? ["are", "You"] : ["is", one.name];
  const also = name === "You" ? " in another window" : "";
  if (one.at === null) return `${name} ${is} here${also}`;
  const heading = headingAt(text, one.at);
  return `${name} ${is} writing${also}${heading ? ` under ${heading}` : ""}`;
};
