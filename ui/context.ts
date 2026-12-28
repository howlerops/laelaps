// Shared context (client-api.md §5.20): the decisions, plans and ideas people keep per project.
// Agents suggest at the end of a task and people keep; every new cloud task on the project starts
// with a note of what is kept. The calls, the shapes, and the words the screens show for them.

import { signal } from "nsh";
import { ApiError, request } from "./hub";

export type Kind = "decision" | "plan" | "idea";
export const KINDS: { id: Kind; label: string; plural: string }[] = [
  { id: "decision", label: "Decision", plural: "Decisions" },
  { id: "plan", label: "Plan", plural: "Plans" },
  { id: "idea", label: "Idea", plural: "Ideas" },
];
export const kindLabel = (kind: string) => KINDS.find((k) => k.id === kind)?.label ?? kind;

export type Entry = {
  id: string;
  project: string;
  kind: Kind;
  state: "suggested" | "kept" | "replaced" | "retired";
  title: string;
  body: string;
  by: { id: string | null; name: string | null } | null;
  agent: string | null;
  thread_id: string | null;
  replaces: string | null;
  /** The kept entry it would take the place of, for a suggestion. */
  replaces_title: string | null;
  replaced_by: string | null;
  version: number;
  created_at_ms: number;
  updated_at_ms: number;
  home: "saved" | "waiting" | "refused" | "both_changed";
  home_error: string | null;
  /** knowledge-ops's copy, while both sides changed it. */
  theirs: { title?: string; text?: string; state?: string } | null;
};
export type ThreadContext = { note: string | null; projects: string[]; entries: Entry[] };
export type Home = {
  /** Whether this hub is set up for knowledge-ops. While it is not, nothing about it shows. */
  available: boolean;
  state: "none" | "checking" | "ok" | "refused" | "elsewhere";
  person: string | null;
  expires_at_ms: number | null;
  workspace: { slug: string; name: string | null } | null;
  waiting: number;
  conflicts: number;
  refused: number;
  retrying: boolean;
};
export type Words = { kind: Kind; title: string; body: string };

// ---- calls --------------------------------------------------------------------------------------

/** Whether this hub keeps shared context: null until asked, false when its routes are not there
 * (an older hub, or one that has it switched off). Nothing about it shows until this is true. */
export const contextOn = signal<boolean | null>(null);

async function asked<T>(call: Promise<T>): Promise<T> {
  try {
    const body = await call;
    contextOn.set(true);
    return body;
  } catch (error) {
    if (error instanceof ApiError && error.status === 404 && contextOn() === null) contextOn.set(false);
    throw error;
  }
}

const path = (id: string, act = "") => `/v1/context/${encodeURIComponent(id)}${act}`;

/** `fresh`: the hub also looks for what changed in knowledge-ops (it answers with what it has). */
export async function listEntries(fresh = false): Promise<Entry[]> {
  return (await asked(request<{ entries: Entry[] }>("GET", fresh ? "/v1/context?fresh=1" : "/v1/context")))?.entries ?? [];
}
export const threadContext = (threadId: string) => request<ThreadContext>("GET", `/v1/threads/${encodeURIComponent(threadId)}/context`);
export const createEntry = (body: Words & { project?: string; thread_id?: string; message_id?: string; replaces?: string }) =>
  request<Entry>("POST", "/v1/context", { body, key: true });
export const editEntry = (e: Entry, words: Words) => request<Entry>("PATCH", path(e.id), { body: { ...words, version: e.version } });
export const keepEntry = (e: Entry, words?: Words) =>
  request<Entry>("POST", path(e.id, "/keep"), { body: words ? { ...words, version: e.version } : {}, key: true });
export const dismissEntry = (e: Entry) => request("POST", path(e.id, "/dismiss"), { key: true });
export const retireEntry = (e: Entry) => request("POST", path(e.id, "/retire"), { key: true });
export const resolveEntry = (e: Entry, use: "mine" | "theirs") => request<Entry>("POST", path(e.id, "/resolve"), { body: { use }, key: true });
export const getHome = () => request<Home>("GET", "/v1/context/home");
export const connectHome = (token: string) => request<Home>("PUT", "/v1/context/home", { body: { token: token.trim() } });
export const disconnectHome = () => request<Home>("DELETE", "/v1/context/home");

export function contextFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Could not reach Laelaps. Try again.";
  if (error.status === 400 || error.status === 503) return sentence(error.message);
  if (error.status === 403) return "Your role does not allow that.";
  if (error.status === 404) return "That entry is gone.";
  if (error.status === 409) return "Someone changed this meanwhile. Look at how it stands now, then try again.";
  return "That did not work. Try again.";
}
const sentence = (text: string) => (text ? `${text[0].toUpperCase()}${text.slice(1)}${/[.!?]$/.test(text) ? "" : "."}` : "That did not work. Try again.");

// ---- words --------------------------------------------------------------------------------------

/** The most a title and a body take (the hub's limits). */
export const TITLE_MAX = 200;
export const BODY_MAX = 4000;

/** Why these words cannot be kept yet, or "". */
export function wordsProblem(w: Words): string {
  if (!w.title.trim()) return "Say it in one line first.";
  if ([...w.title.trim()].length > TITLE_MAX) return `Keep the line under ${TITLE_MAX} characters.`;
  if ([...w.body.trim()].length > BODY_MAX) return `Keep the details under ${BODY_MAX} characters.`;
  return "";
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
export function day(ms: number, now = Date.now()): string {
  const d = new Date(ms);
  const year = d.getFullYear() === new Date(now).getFullYear() ? "" : `, ${d.getFullYear()}`;
  return `${MONTHS[d.getMonth()]} ${d.getDate()}${year}`;
}

/** Under an entry's title: who and when, and where it stands with knowledge-ops when that matters
 * (`connected`: this person has knowledge-ops connected). */
export function entryLine(e: Entry, connected: boolean, now = Date.now()): string {
  const parts = [e.by?.name, day(e.updated_at_ms, now)].filter(Boolean) as string[];
  if (e.state === "replaced") parts.push("replaced");
  else if (e.state === "retired") parts.push("retired");
  else if (e.home === "refused") parts.push("not in knowledge-ops");
  else if (e.home === "waiting" && connected) parts.push("on its way to knowledge-ops");
  return parts.join(" · ");
}

const PLAN_STALE_MS = 30 * 24 * 60 * 60 * 1000;
/** A plan nobody touched for 30 days gets "Still true?" beside it. */
export const stillTrue = (e: Entry, now = Date.now()) => e.state === "kept" && e.kind === "plan" && now - e.updated_at_ms > PLAN_STALE_MS;

const WARN_MS = 14 * 24 * 60 * 60 * 1000;
/** Where the person's knowledge-ops connection stands, in a line; `ask` when it needs them. */
export function homeLine(h: Home, now = Date.now()): { text: string; ask: boolean } {
  const wait = h.waiting === 1 ? "1 entry waits" : `${h.waiting} entries wait`;
  if (!h.available) return { text: "This Laelaps is not set up for knowledge-ops, so entries stay here.", ask: false };
  if (h.state === "none") return { text: "Entries stay in Laelaps until you connect knowledge-ops, their permanent home.", ask: true };
  if (h.state === "refused")
    return { text: `knowledge-ops no longer takes your token. Connect a new one${h.waiting ? `; ${wait} here until then` : ""}.`, ask: true };
  if (h.state === "elsewhere") return { text: "That token opens another knowledge-ops workspace than this Laelaps uses. Connect one from the same workspace.", ask: true };
  const left = (h.expires_at_ms ?? Infinity) - now;
  if (left <= 0) return { text: "Your knowledge-ops token is over 90 days old and stops working any time now. Connect a new one.", ask: true };
  if (left < WARN_MS) return { text: `Your knowledge-ops token runs out by ${day(h.expires_at_ms!, now)}. Connect a new one before then.`, ask: true };
  if (h.state === "checking") return { text: "Checking your token. knowledge-ops can take a few minutes to wake up.", ask: false };
  const where = h.workspace?.name || h.workspace?.slug || "knowledge-ops";
  if (h.waiting) return { text: `Connected to ${where} in knowledge-ops. ${wait} to be sent${h.retrying ? "; it has not answered yet" : ""}.`, ask: false };
  return { text: `Everything is saved in ${where} in knowledge-ops${h.person ? `, as ${h.person}` : ""}.`, ask: false };
}

// ---- a task ------------------------------------------------------------------------------------

/** An agent's message without the block that lists its suggestions: they show as cards. A block
 * still being written is hidden from its first line on. */
export function withoutSuggestions(text: string): string {
  const at = text.lastIndexOf("```laelaps-context");
  if (at < 0) return text;
  const close = text.indexOf("\n```", at + 3);
  const rest = close < 0 ? "" : text.slice(close + 4);
  return (text.slice(0, at).trimEnd() + (rest.trim() ? `\n\n${rest.trim()}` : "")).trimEnd();
}

/** The first line of a message as an entry's title, and the rest as its body. */
export function wordsFrom(message: string): Words {
  const text = withoutSuggestions(message).trim();
  const [first = "", ...rest] = text.split("\n");
  const title = first.replace(/^[#>\s*-]+/, "").replace(/\*\*/g, "").trim();
  const cut = [...title];
  if (cut.length > TITLE_MAX) return { kind: "decision", title: `${cut.slice(0, TITLE_MAX - 1).join("")}…`, body: [...text].slice(0, BODY_MAX).join("") };
  return { kind: "decision", title, body: [...rest.join("\n").trim()].slice(0, BODY_MAX).join("") };
}
