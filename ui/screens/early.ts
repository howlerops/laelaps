// The early start (M7-020): a task's cloud copy takes a while to come up, and none of that needs the
// words, so it is asked for while they are still typed. The hub keeps the copy for whoever typed, out of
// sight, and the Start that follows gets it when the repo, the branch, the sign-in and the rest are still
// the same. Nothing runs in it before that. One that no Start came for is deleted by the hub. A message
// typed to a task whose computer sleeps wakes it the same way.
//
// All of this only saves time: whatever goes wrong here, Start and Send work as they always did, so the
// page never says anything of it.

import { cleanup, computed, effect, signal } from "nsh";
import { askEarly, dropEarly, ownWorkspaces, session, wakeEarly, type Workspace, type WorkspaceBody, workspaceBody } from "../hub";
import { cloud, isAdmin } from "../store";
import { draft, formOf, launching } from "./draft";

/** Words enough to mean a task. */
const WORDS = 3;
/** How long the form has to hold still: briefly for the first copy, longer before it is traded for one
 * with another repo or branch, which may be half typed. */
const FIRST_MS = 300;
const CHANGED_MS = 1_500;
/** Typing goes on: the hub keeps the copy for five minutes after it was last asked for. */
const AGAIN_MS = 120_000;
/** After a refusal. */
const QUIET_MS = 60_000;
/** An emptied box: the words may come back. */
const EMPTY_MS = 30_000;
/** A computer that is up sleeps after ten minutes without work. */
const WAKE_MS = 120_000;

type Asked = { body: string; at: number; settled: boolean; answer: Promise<void> };
let last: Asked | null = null;
let quietUntil = 0;
/** The form's words were typed here: words that were put there start nothing. */
const typed = signal(false);

function ask(body: string): void {
  if (Date.now() < quietUntil) return;
  const asked: Asked = { body, at: Date.now(), settled: false, answer: Promise.resolve() };
  asked.answer = askEarly(JSON.parse(body) as Omit<WorkspaceBody, "name">)
    .catch(() => {
      quietUntil = Date.now() + QUIET_MS;
      if (last === asked) last = null;
    })
    .finally(() => (asked.settled = true));
  last = asked;
}
const drop = () => void dropEarly().catch(() => {});

/** What a new sign-in or key makes of the copy that waits: the hub lets go of it, so the next words ask
 * again. */
export const forgetEarly = (): void => {
  last = null;
};
/** The task has started. The hub gave it the copy that waited, or let go of that one; one that was still
 * being asked for then is let go of here. */
export function startedEarly(): void {
  const was = last;
  last = null;
  typed.set(false);
  if (was && !was.settled) void was.answer.then(() => (last ? undefined : drop()));
}

/** Starts the form's copy while it is typed. `signin`: the copy the sign-ins will come from, as Start will
 * send it; "" when none is copied, null while that isn't known or is missing. `known`: whether a repo is
 * one the person can have, and not half a name. Returns what to call at each change of the words. */
export function earlyStart(signin: () => string | null, known: (repo: string) => boolean): () => void {
  const enough = computed(() => typed() && (draft.prompt().trim().length >= WORDS || draft.files.list().length > 0));
  /** The request as it would go now, or "". */
  const wanted = computed(() => {
    if (!enough() || !isAdmin() || launching() || draft.forkFrom() || draft.build()) return "";
    const form = formOf();
    const repos = form.repos.map((r) => r.repo.trim()).filter(Boolean);
    if (repos.length === 0 ? !draft.noRepo() : !repos.every(known)) return "";
    const from = signin();
    if (from === null) return "";
    const built = workspaceBody({ ...form, name: "early", prompt: "", loginFrom: from });
    if ("error" in built) return "";
    const { name: _name, ...body } = built.body;
    return JSON.stringify(body);
  });
  effect(() => {
    const body = wanted();
    if (!body || (last && last.body === body && Date.now() - last.at < AGAIN_MS)) return;
    const soon = setTimeout(() => ask(body), last ? CHANGED_MS : FIRST_MS);
    cleanup(() => clearTimeout(soon));
  });
  effect(() => {
    if (enough() || launching()) return;
    const gone = setTimeout(() => {
      if (!last) return;
      last = null;
      drop();
    }, EMPTY_MS);
    cleanup(() => clearTimeout(gone));
  });
  return () => {
    typed.set(true);
    const body = wanted();
    if (!body) return;
    const now = Date.now();
    if (last ? last.body === body && now - last.at >= AGAIN_MS : quietUntil > 0 && now >= quietUntil) {
      quietUntil = 0;
      ask(body);
    }
  };
}

/** Whether a repo is one the person's tasks used, which needs no list from GitHub. */
export const usedRepo = (repo: string): boolean => ownWorkspaces(cloud(), session()?.user?.id).some((w) => (w.repos ?? []).some((r) => r.repo.toLowerCase() === repo.toLowerCase()));

const woken = new Map<string, number>();
/** A message is being typed for a task in `w`: wakes its computer if it sleeps, and keeps it up if not. */
export function typingTo(w: Workspace | undefined, text: string): void {
  if (!w || !text.trim() || !isAdmin() || w.run_state !== "running") return;
  const now = Date.now();
  if (now - (woken.get(w.workspace_id) ?? 0) < WAKE_MS) return;
  woken.set(w.workspace_id, now);
  void wakeEarly(w.workspace_id).catch(() => {});
}
