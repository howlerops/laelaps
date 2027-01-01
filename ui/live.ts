// The room of an idea's page (IDEA-044): the socket to it, and what a person typed that isn't there yet.
// The words themselves are sharedPage.ts. Until the room is heard the page is the idea as it was read
// (`seed`), so a slow line changes nothing for whoever reads or writes, and it is tried for as long as the
// page is open. Where a Laelaps has no room `state` is "off", and one person writes at a time
// (screens/Idea.tsx, Writer).

import { cleanup, computed, signal, untracked } from "nsh";
import { ApiError, newId, request, socketUrl } from "./hub";
import { getVersion, listVersions, liveDrafts } from "./ideas";
import { type Other, SharedPage } from "./sharedPage";
import { type Change, transform, typed } from "./together";
import { reworded } from "./wordDiff";

/** So long before the socket is opened again: longer each time it fails, up to the second. */
const AGAIN_MS = 1500;
const AGAIN_MOST_MS = 10_000;
/** A socket that didn't answer the last ping when the next is due is dead, though nobody closed it: a phone
 * that changed networks. */
const PING_MS = 15_000;
/** So long the page may take to open before that is tried anew, and so much longer after each try. */
const OPEN_MS = 12_000;
const OPEN_MORE_MS = 6000;
const OPEN_MOST_MS = 30_000;
/** What I typed is answered at once. Nothing heard for so long, and the line is dead. */
const ANSWER_MS = 10_000;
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
  let pingedAt = 0;
  let failed = 0;
  /** Counts the tries: what one that was given up still brings is not listened to. */
  let go = 0;
  let slow: ReturnType<typeof setTimeout> | null = null;
  /** The page is being saved past the room, which is not to be opened meanwhile. */
  let apart = false;
  const page = new SharedPage(
    (said) => socket?.send(JSON.stringify(said)),
    () => tick.set(untracked(tick) + 1),
  );

  const giveUp = () => {
    go++;
    if (slow) clearTimeout(slow);
    if (retry) clearTimeout(retry);
    slow = retry = null;
    // Not waited for: a dead line closes when it likes.
    const old = socket;
    socket = null;
    old?.close();
    page.away();
  };
  const again = () => {
    giveUp();
    if (stopped) return;
    if (untracked(state) === "live") state.set("connecting");
    if (untracked(state) !== "off") retry = setTimeout(() => void open(), Math.min(AGAIN_MS * 2 ** failed++, AGAIN_MOST_MS));
  };
  const open = async () => {
    if (stopped || apart) return;
    const mine = ++go;
    const over = () => stopped || mine !== go;
    slow = setTimeout(() => !over() && again(), Math.min(OPEN_MS + OPEN_MORE_MS * failed, OPEN_MOST_MS));
    try {
      const { ticket } = await request<{ ticket: string }>("POST", path("/live-ticket"), { body: {} });
      if (over()) return;
      const before = page.before;
      const back = before ? `&room=${encodeURIComponent(before.room)}&rev=${before.rev}` : "";
      const ws = new WebSocket(socketUrl(path(`/live?ticket=${encodeURIComponent(ticket)}&window=${window}${back}`)));
      socket = ws;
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
        if (said.t !== "page") return;
        failed = pingedAt = 0;
        if (slow) clearTimeout(slow);
        if (!stopped) void leftHere().then(() => socket === ws && !stopped && state.set("live"));
      };
      ws.onclose = () => socket === ws && again();
    } catch (error) {
      if (over()) return;
      // No room here, or no such idea; the page itself says which. Anything else may pass.
      const none = error instanceof ApiError && error.status >= 400 && error.status < 500 && ![401, 408, 429].includes(error.status);
      if (none && (error.status === 404 || !page.opened)) {
        giveUp();
        state.set("off");
      } else again();
    }
  };
  /** There is a page: what was left on this device goes in beside it. */
  let had: Promise<void> | null = null;
  const leftHere = () =>
    (had ??= (async () => {
      const left = await lefts.take();
      // Somebody who may only look now keeps what they wrote here.
      if (stopped || !left || !page.writes) return;
      kept = true;
      if (left.title !== undefined) page.name(left.title);
      if (left.body !== page.text) putIn(left.from, left.body);
    })());
  /** Puts in what I wrote over other words than the page has now. */
  const putIn = (before: string, now: string) => {
    // The page has one kind of line end (crates/page-worker, room.rs).
    const [from, body] = [before, now].map((text) => text.replace(/\r\n?/g, "\n"));
    const mine: Change = typed(from, body);
    page.putIn(transform(reworded(from, page.text), mine)[1]);
  };
  void open();
  const beat = setInterval(() => {
    if (!socket || !page.opened) return;
    if (pingedAt > heardAt) return again();
    try {
      socket.send('{"t":"ping"}');
      pingedAt = Date.now();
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
      if (untracked(state) === "live" && Date.now() - Math.max(since, heardAt) > ANSWER_MS) again();
    }
  }, KEEP_MS);
  cleanup(() => {
    if (slow) clearTimeout(slow);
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
    /** There is a page: the room's, or until that is heard the idea's. */
    ready: read((p) => p.ready),
    /** The room was heard, if only once. */
    opened: read((p) => p.opened),
    /** Words of mine that are on this device alone. */
    pending: read((p) => p.pending),
    tooLong: read((p) => p.tooLong),
    others: read((p) => p.others),
    /** The idea was read: that is the page until the room is heard. */
    seed: (idea: { version: number; title: string; body: string }, writes: boolean) => {
      if (stopped || untracked(state) === "off") return;
      page.seed(idea, writes);
      void leftHere();
    },
    /** Saves the page past a room that can't be reached yet, with `run`; the room opens once that is over. */
    past: async <T,>(run: () => Promise<T>): Promise<T> => {
      apart = true;
      giveUp();
      try {
        return await run();
      } finally {
        apart = false;
        if (!stopped && untracked(state) !== "off") void open();
      }
    },
    /** Words typed in the old box over version `base`, which were never saved. */
    putInOver: async (base: number, body: string): Promise<boolean> => {
      const from = (await listVersions(id)).find((v) => v.number === base && !v.deleted);
      if (!from) return false;
      const was = (await getVersion(id, from.id)).body ?? "";
      if (stopped) return false;
      putIn(was, body);
      // These were kept elsewhere until now.
      kept = true;
      if (page.pending) await lefts.keep(page.left);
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
