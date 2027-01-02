// Ideas (client-api.md §5.21): the requests of the ideas screens, whether this hub has ideas on, and
// the words a person is still writing, kept on the device until they are saved.

import { effect, openUrl, signal, Storage, untracked } from "nsh";
import { agentLabel, ApiError, newId, request, session } from "./hub";
import { age } from "./status";

/** Who wrote something; `agent` when an agent did, for that person. */
/** `with`: who else wrote it, at the same time (IDEA-044). */
export type Person = { id: string; name: string; agent?: string; with?: { id: string; name: string }[]; /** Whose suggested change they accepted (IDEA-046). */ accepted?: Person };
/** An idea as it reads now; the lists leave out `body`. */
export type Idea = {
  id: string;
  title: string;
  body?: string;
  version: number;
  version_id: string;
  by: Person;
  /** Comments and suggested changes that are open on it (IDEA-046). */
  comments?: number;
  created_at_ms: number;
  updated_at_ms: number;
};
/** One saved wording; `number` is null for one that came second and was set aside. */
export type Version = {
  id: string;
  number: number | null;
  /** The number of the version it was written over; 0 for the first. */
  base: number;
  title: string;
  body?: string;
  by: Person;
  created_at_ms: number;
  deleted: { by: Person; at_ms: number } | null;
};
/** What somebody said, pasted in as text; the list leaves out `body`. */
export type Talk = {
  id: string;
  title: string;
  body?: string;
  /** `[start, end, from_ms, to_ms]`: bytes of `body`, and when they were said (IDEA-020). */
  sentences?: [number, number, number | null, number | null][];
  chars: number;
  by: Person;
  created_at_ms: number;
};

/** A stretch of a talk, in the speaker's own words (IDEA-006): `start` to `end` in bytes, and `said` when
 * that was in the talk's recording, in milliseconds. */
export type Thought = { id: string; talk_id: string; talk_title: string; words: string; start: number; end: number; said: readonly [number, number] | null; by: Person; created_at_ms: number };

/** Most characters in a title, and most bytes in a page and in a talk (the hub refuses more). */
export const TITLE_MAX = 200;
/** What an idea starts with is Teumi's first message too (a question takes 20,000 on the hub). */
export const START_MAX = 20_000;
export const PAGE_MAX_BYTES = 256 * 1024;
export const TALK_MAX_BYTES = 512 * 1024;

const at = (id: string, rest = "") => `/v1/ideas/${encodeURIComponent(id)}${rest}`;

/** Whether this hub has ideas on; null until it has answered once. */
export const ideasOn = signal<boolean | null>(null);
/** The ideas, newest change first. */
export const ideas = signal<Idea[]>([]);
/** There are more ideas than the first answer holds. */
export const moreIdeas = signal<number | null>(null);
export const ideasError = signal("");

// Another person on this device, or the same one in another group, never sees the last one's list.
let whose = "";
effect(() => {
  const now = session();
  const who = `${now?.user?.id ?? ""} ${now?.org?.id ?? ""}`;
  if (who === whose) return;
  whose = who;
  untracked(() => {
    ideas.set([]);
    ideasOn.set(null);
    moreIdeas.set(null);
    ideasError.set("");
  });
});

/** Reads the list; a hub without ideas answers 404, and the app then shows nothing of them. */
export async function loadIdeas(): Promise<void> {
  const asked = whose;
  try {
    const answer = await request<{ ideas?: Idea[]; next?: number | null }>("GET", "/v1/ideas");
    if (asked !== whose) return;
    const first = answer?.ideas ?? [];
    const last = first[first.length - 1];
    // Older ones a person asked for ("Show more") stay under the newest.
    const older = answer?.next != null && last ? ideas().filter((i) => i.updated_at_ms <= last.updated_at_ms && !first.some((f) => f.id === i.id)) : [];
    ideas.set([...first, ...older]);
    if (older.length === 0) moreIdeas.set(answer?.next ?? null);
    ideasOn.set(true);
    ideasError.set("");
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) ideasOn.set(false);
    else if (!(error instanceof ApiError && error.status === 401)) ideasError.set("Can't reach your ideas right now. Try again in a moment.");
  }
}

export async function loadMoreIdeas(): Promise<void> {
  const next = moreIdeas();
  if (next === null) return;
  const asked = whose;
  try {
    const answer = await request<{ ideas?: Idea[]; next?: number | null }>("GET", `/v1/ideas?before=${next}`);
    if (asked !== whose) return;
    const known = new Set(ideas().map((i) => i.id));
    ideas.set([...ideas(), ...(answer?.ideas ?? []).filter((i) => !known.has(i.id))]);
    moreIdeas.set(answer?.next ?? null);
  } catch (error) {
    ideasError.set(ideaFailure(error));
  }
}

/** What a refusal means to a person. */
export function ideaFailure(error: unknown): string {
  if (!(error instanceof ApiError) || error.status === 0) return "No connection. Your words are kept on this device.";
  if (error.status === 403) return "You can read this, but not change it.";
  if (error.status === 404) return "This idea is gone. Someone deleted it.";
  if (error.status === 413) return "That's too long to save in one go. Split it in parts.";
  if (error.code === "last_version") return "This is the only wording left. Delete the whole idea instead.";
  if (error.code === "talk_not_added") return error.message;
  return `That didn't go through (${error.status}). Your words are kept on this device.`;
}

export const getIdea = (id: string) => request<Idea>("GET", at(id));
export const getVersion = (id: string, version: string) => request<Version>("GET", at(id, `/versions/${encodeURIComponent(version)}`));
export const deleteIdea = (id: string) => request("DELETE", at(id));
export const deleteVersion = (id: string, version: string) => request<Version>("DELETE", at(id, `/versions/${encodeURIComponent(version)}`));
export const getTalk = (id: string, talk: string) => request<Talk>("GET", at(id, `/talks/${encodeURIComponent(talk)}`));
export const deleteTalk = (id: string, talk: string) => request("DELETE", at(id, `/talks/${encodeURIComponent(talk)}`));

export async function listVersions(id: string): Promise<Version[]> {
  const all: Version[] = [];
  let next: number | null = null;
  do {
    const answer: { versions?: Version[]; next?: number | null } | null = await request("GET", at(id, next === null ? "/versions" : `/versions?before=${next}`));
    all.push(...(answer?.versions ?? []));
    next = answer?.next ?? null;
  } while (next !== null && all.length < 1000);
  return all;
}

export async function listTalks(id: string): Promise<Talk[]> {
  return (await request<{ talks?: Talk[] }>("GET", at(id, "/talks")))?.talks ?? [];
}

export async function listThoughts(id: string): Promise<Thought[]> {
  return (await request<{ thoughts?: Thought[] }>("GET", at(id, "/thoughts")))?.thoughts ?? [];
}
/** Keeps sentences `from` to `to` of a talk as a thought. */
export const markThought = (id: string, talk: string, from: number, to: number) => request<Thought>("POST", at(id, "/thoughts"), { body: { talk, from, to } });
export const deleteThought = (id: string, thought: string) => request("DELETE", at(id, `/thoughts/${encodeURIComponent(thought)}`));
/** Takes a talk's thoughts away, so that it can be split afresh. */
export const clearThoughts = (id: string, talk: string) => request("DELETE", at(id, `/talks/${encodeURIComponent(talk)}/thoughts`));

// ---- sketches (IDEA-026) ------------------------------------------------------------------------

/** `url` opens this version, while the link is on; only the group is shown it. */
export type SketchVersion = { number: number; title: string; by: Person; created_at_ms: number; url: string | null };
/** A web page Teumi built to show the idea. Whoever has its link can open it, while it is on. */
export type Sketch = {
  id: string;
  title: string;
  version: number;
  by: Person;
  updated_at_ms: number;
  /** `version` is the one it shows. */
  link: { url: string; version?: number; by: Person; at_ms: number } | null;
  versions: SketchVersion[];
};
const sketchAt = (id: string, sketch: string, rest = "") => at(id, `/sketches/${encodeURIComponent(sketch)}${rest}`);
export async function listSketches(id: string): Promise<Sketch[]> {
  return (await request<{ sketches?: Sketch[] }>("GET", at(id, "/sketches")))?.sketches ?? [];
}
/** Puts a version of a sketch on its link, which turns the link on when it is off; on again is a new
 * link. It shows that version until a person puts another on it (IDEA-045). */
export const linkSketch = (id: string, sketch: string, version: number) => request<Sketch>("POST", sketchAt(id, sketch, "/link"), { body: { version } });
export const unlinkSketch = (id: string, sketch: string) => request<Sketch>("DELETE", sketchAt(id, sketch, "/link"));
/** Opens a sketch in the browser for the person signed in here, whether its link is on or not: the
 * newest version, or `version`. The address is made for this press and works once. Answers what went
 * wrong in words, or "". */
export async function openSketch(id: string, sketch: string, version?: number): Promise<string> {
  let url = "";
  try {
    url = (await request<{ url: string }>("POST", sketchAt(id, sketch, "/open"), { body: version ? { version } : {} })).url;
  } catch (error) {
    if (error instanceof ApiError && error.status === 404) return "This sketch isn't here any more.";
    if (error instanceof ApiError && error.code === "no_sketch_address") return "This Laelaps can't show sketches yet.";
    return "Couldn't open it right now. Try again in a moment.";
  }
  try {
    await openUrl(url);
    return "";
  } catch {
    return "The browser didn't open. If it asked about pop-ups, allow them for Laelaps and press again.";
  }
}
export const deleteSketch = (id: string, sketch: string) => request("DELETE", sketchAt(id, sketch));

/** `key` names one press, so that trying it again after a lost answer makes nothing twice. */
export const createIdea = (title: string, body: string, key: string) => request<Idea>("POST", "/v1/ideas", { body: { title, body }, key });
export const addTalk = (id: string, title: string, body: string, key: string) => request<Talk>("POST", at(id, "/talks"), { body: { title, body }, key });

/** What a save came to: saved, or someone else saved first (`theirs`), and the hub set these words
 * aside as a wording of their own. */
export type SaveResult = { state: "saved"; idea: Idea } | { state: "second"; theirs: Idea };

export async function saveIdea(id: string, base: number, title: string, body: string): Promise<SaveResult> {
  try {
    return { state: "saved", idea: await request<Idea>("POST", at(id, "/versions"), { body: { base, title, body } }) };
  } catch (error) {
    if (error instanceof ApiError && error.status === 409 && error.code === "conflict") return { state: "second", theirs: error.body.idea as Idea };
    throw error;
  }
}

// ---- asking (IDEA-005) --------------------------------------------------------------------------

/** `cloud`: the person's cloud computer for ideas (IDEA-035), which wakes when it is asked. `away_since`:
 * since when that one is not connected, "" when nobody knows: it sleeps, starts, or is gone. */
export type Computer = { id: string; name: string; presence: "online" | "asleep" | "offline"; cloud?: boolean; away_since?: string };
/** The conversation about an idea, if there is one, and the computer it is on or would be on. `cloud`:
 * the machine of the person's cloud computer for ideas, if they have one. `over`: that was started over
 * since, and the next question starts a new conversation there. `earlier`: the ones before it. */
export type AskState = { thread_id: string | null; computer: Computer | null; computers: Computer[]; over?: boolean; earlier?: Earlier[]; cloud?: string | null };
/** A conversation about the idea from before the one there is, by what was asked first. */
export type Earlier = { thread_id: string; title: string; created_at_ms: number };
/** Where a question goes: a computer of the person's own, or the cloud, with the workspace whose
 * sign-in it copies, and the cloud computer that a new one replaces. `restart`: that one did not answer,
 * and starts over unless it is connected by then. Left out, the hub takes the conversation's, or one that is connected. */
export type AskAt = { machine_id: string; login_from?: string; replaces?: string; restart?: true };
export const CLOUD = "cloud";

export const askState = (id: string) => request<AskState>("GET", at(id, "/ask"));
/** What is asked: a question, with files for Teumi to open, or the thoughts of a talk. `start`: the
 * words the idea was started with, which Teumi makes its title and its page from (IDEA-040). */
export type Question = { text: string; files?: string[]; start?: true; draft?: Fill; /** Comments to go through, and words of the page that are meant (IDEA-046). */ comments?: string[]; quote?: string } | { split: string } | { talk: string };
/** What Teumi does for a part of an idea that has nothing in it, or not what matters of it (IDEA-041). */
export type Fill = "page" | "detours" | "interview" | "files" | "comments" | "change";
export const askIdea = (id: string, question: Question, key: string, fresh = false, where?: AskAt) =>
  request<{ thread_id: string; task_id: string; computer: Computer; text?: string }>("POST", at(id, "/ask"), { body: { ...question, ...where, ...(fresh ? { fresh } : {}) }, key });

export function askFailure(error: unknown, cloud = false): string {
  if (error instanceof ApiError) {
    if (error.code === "cloud_starting") return "Your cloud computer is still starting. Ask again in half a minute.";
    if (error.code === "cloud_full") return "There is no room for another cloud computer right now. Try again later.";
    if (error.code === "no_sign_in" || error.code === "invalid_state") return "Teumi has no sign-in to use in the cloud any more. Sign in again, then ask.";
    if (cloud && error.status === 403) return "Only admins can ask in the cloud.";
    if (cloud && ["no_agent", "old_runner", "old_agent"].includes(error.code)) return "Your cloud computer is out of date. Press Ask again to start a new one.";
    if (error.code === "no_computer") return "None of your computers is connected.";
    if (error.code === "no_agent") return `${error.message}. Install it there, then run laelaps rc again.`;
    if (error.code === "old_runner") return `${error.message}. Update it there, then run laelaps rc again.`;
    if (error.code === "old_agent") return `${error.message}. Run teumi upgrade there, then laelaps rc again.`;
    if (error.status === 404 && error.message.includes("file")) return "That file was deleted. Take it off, then ask again.";
    if (error.code === "asked_twice") return "Another window of yours just asked. Ask again.";
    if (error.status === 413) return "That's too long for one question. Add it as notes, with Add.";
    if (error.status >= 500) return "That didn't go through. Try again in a moment.";
  }
  return ideaFailure(error).replace("Your words are kept on this device.", "Try again in a moment.");
}

/** A file that goes with the next question. */
export type Given = { id: string; name: string };
/** How many the hub takes with one question. */
export const GIVEN_MAX = 3;
/** Questions typed and not asked yet, and the files that go with them, while the app is open: on a phone the conversation is closed
 * whenever the page is looked at. */
const typed = new Map<string, string>();
const typedKey = (id: string) => `${session()?.user?.id ?? ""} ${id}`;
export const typedQuestion = (id: string) => typed.get(typedKey(id)) ?? "";
export const keepQuestion = (id: string, text: string) => void typed.set(typedKey(id), text);
/** The next conversation as the person has it so far, kept through a trip to a sign-in: where it goes
 * once they picked, whether it is a new one beside an earlier one, and the cloud computer it replaces;
 * and what was asked last without an answer, with its key, so that asking it again asks it once. */
export type Next = { place: string; fresh: boolean; replaces: string; key: string; asked: string };
const next = new Map<string, Next>();
export const keptNext = (id: string): Next => next.get(typedKey(id)) ?? { place: "", fresh: false, replaces: "", key: "", asked: "" };
export const keepNext = (id: string, now: Partial<Next>) => void next.set(typedKey(id), { ...keptNext(id), ...now });
/** The words an idea was started with, until they are with Teumi (IDEA-040). They outlive a trip to a
 * sign-in, which can reload the app on a phone; after a while they are only typed for the person, so
 * that opening a page never starts anything on its own. Their key goes with them: another window, or the app
 * opened again, sends the same question and not a second one. */
const FIRST_MS = 30 * 60_000;
const firstKey = (id: string) => `laelaps.idea.first.${session()?.user?.id ?? ""}.${id}`;
export const keepFirst = (id: string, words: string) => Storage.setItem(firstKey(id), JSON.stringify({ words, at: Date.now(), key: newKey() })).catch(() => {});
export const dropFirst = (id: string) => void Storage.removeItem(firstKey(id)).catch(() => {});
export async function takeFirst(id: string): Promise<{ words: string; key: string; fresh: boolean } | null> {
  try {
    const kept = JSON.parse((await Storage.getItem(firstKey(id))) ?? "null");
    return typeof kept?.words === "string" ? { words: kept.words, key: String(kept.key ?? newKey()), fresh: Date.now() - kept.at < FIRST_MS } : null;
  } catch {
    return null;
  }
}
/** Where a new conversation goes on this device, once somebody picked: "cloud", a computer's id, or ""
 * for a computer that is connected, else the cloud. */
export const askPlace = signal("");
const PLACE_KEY = "laelaps.ask.place";
export const loadAskPlace = () => Storage.getItem(PLACE_KEY).then((kept) => askPlace.set(kept ?? ""), () => {});
export const keepAskPlace = (id: string) => {
  askPlace.set(id);
  void Storage.setItem(PLACE_KEY, id).catch(() => {});
};
/** A question on its way, for a page that is closed and opened meanwhile: how it reads, whether it goes to
 * the cloud, what of it was in the box, and in the end null when it went, or what went wrong. */
export type Going = { shown: string; cloud: boolean; box: { text: string; files: Given[] } | null; end: Promise<{ error: unknown } | null> };
const going = new Map<string, Going>();
export const goingNow = (id: string) => going.get(typedKey(id));
export const setGoing = (id: string, now: Going | null) => void (now ? going.set(typedKey(id), now) : going.delete(typedKey(id)));
const given = new Map<string, Given[]>();
export const givenFiles = (id: string) => given.get(typedKey(id)) ?? [];
export const keepGiven = (id: string, files: Given[]) => void given.set(typedKey(id), files);

// ---- words not saved yet ------------------------------------------------------------------------

/** The page as a person is writing it, over version `base`. */
export type Draft = { base: number; title: string; body: string };
/** A talk that is typed or pasted and not added yet. */
export type TalkDraft = { title: string; body: string; key: string };

/** This window, among others that may have the same idea open. */
const WINDOW = newId("win");
/** Windows that can each keep words of their own for one idea. */
const PLACES = 8;
type Kept = { window?: string; kept_at?: number };

/** Unsaved words on this device, per person and idea, and per window: two windows on one idea each
 * keep their own, and one that saves never clears the other's. */
function drafts<T extends object>(kind: "page" | "talk" | "live", id: string, fits: (v: Record<string, unknown>) => boolean) {
  const base = `laelaps.idea.${kind}.${session()?.user?.id ?? ""}.${id}`;
  const place = (n: number) => (n === 0 ? base : `${base}.${n}`);
  const at = async (n: number): Promise<(T & Kept) | null> => {
    try {
      const kept = JSON.parse((await Storage.getItem(place(n))) ?? "null");
      return kept && typeof kept === "object" && fits(kept) ? (kept as T & Kept) : null;
    } catch {
      return null;
    }
  };
  let mine = -1;
  let last: Promise<unknown> = Promise.resolve();
  /** One after the other, or an older keystroke could land over a newer one. */
  const inOrder = <R>(work: () => Promise<R>): Promise<R> => {
    const next = last.then(work, work);
    last = next.catch(() => {});
    return next;
  };
  const write = (n: number, draft: T) => Storage.setItem(place(n), JSON.stringify({ ...draft, window: WINDOW, kept_at: Date.now() })).catch(() => {});
  return {
    /** The newest words left here, which are this window's from now on. */
    take: (): Promise<T | null> =>
      inOrder(async () => {
        let newest: (T & Kept) | null = null;
        for (let n = 0; n < PLACES; n += 1) {
          const kept = await at(n);
          if (kept && (!newest || (kept.kept_at ?? 0) > (newest.kept_at ?? 0))) {
            newest = kept;
            mine = n;
          }
        }
        if (!newest) return null;
        const { window: _window, kept_at: _at, ...words } = newest;
        await write(mine, words as unknown as T);
        return words as unknown as T;
      }),
    keep: (draft: T | null): Promise<void> =>
      inOrder(async () => {
        // Another window took these up: they are its own now.
        if (mine >= 0) {
          const kept = await at(mine);
          if (kept && kept.window !== WINDOW) mine = -1;
        }
        if (!draft) {
          if (mine >= 0) await Storage.removeItem(place(mine)).catch(() => {});
          mine = -1;
          return;
        }
        for (let n = 0; mine < 0 && n < PLACES; n += 1) {
          if (await at(n)) continue;
          await write(n, draft);
          // Two windows can pick a place at the same moment; the last one to write has it.
          if ((await at(n))?.window === WINDOW) mine = n;
        }
        if (mine < 0) mine = PLACES - 1;
        await write(mine, draft);
      }),
  };
}
const words = (v: Record<string, unknown>) => typeof v.title === "string" && typeof v.body === "string";
export const pageDrafts = (id: string) => drafts<Draft>("page", id, (v) => words(v) && typeof v.base === "number");
/** Words that the room of the page doesn't have yet: `body` was written over `from` (live.ts), and the title
 * where that is one of them. */
export type Left = { from: string; body: string; title?: string };
export const liveDrafts = (id: string) => drafts<Left>("live", id, (v) => typeof v.from === "string" && typeof v.body === "string");
export const talkDrafts = (id: string) => drafts<TalkDraft>("talk", id, (v) => words(v) && typeof v.key === "string");
export const newKey = () => newId("idk");

// ---- in words -----------------------------------------------------------------------------------

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
/** What notes are called until someone names them: "Notes of Dec 25". */
export const talkTitle = (now = new Date()) => `Notes of ${MONTHS[now.getMonth()]} ${now.getDate()}`;

/** "just now", "4m ago", "2h ago". */
export const ago = (ms: number) => {
  const short = age(new Date(ms).toISOString());
  return !short || short === "now" ? "just now" : `${short} ago`;
};
/** "you" for the person signed in, else the name. */
const person = (by: Pick<Person, "id" | "name">) => (by.id === session()?.user?.id ? "you" : by.name);
const together = (by: Person) => {
  const all = [by, ...(by.with ?? [])].map(person);
  return all.length > 1 ? `${all.slice(0, -1).join(", ")} and ${all[all.length - 1]}` : all[0];
};
/** "you", "Bo", "Bo and you" where they wrote at once, or "Teumi, for you" when an agent wrote it. */
export const whoOf = (by: Person) => (by.agent ? `${agentLabel(by.agent)}, for ${person(by)}` : together(by));
/** Who to name at the start of a sentence: "You", "Bo", "Teumi". */
export const nameOf = (by: Person) => (by.agent ? agentLabel(by.agent) : person(by) === "you" ? "You" : by.name);
export const bytes = (text: string): number => {
  let n = 0;
  for (const letter of text) {
    const code = letter.codePointAt(0)!;
    n += code < 0x80 ? 1 : code < 0x800 ? 2 : code < 0x10000 ? 3 : 4;
  }
  return n;
};
/** "about 1,200 words", from a talk's length. */
export const roughWords = (chars: number) => {
  const n = Math.max(1, Math.round(chars / 5.5));
  const round = n < 100 ? n : n < 1000 ? Math.round(n / 10) * 10 : Math.round(n / 100) * 100;
  return `about ${String(round).replace(/\B(?=(\d{3})+$)/g, ",")} ${round === 1 ? "word" : "words"}`;
};
