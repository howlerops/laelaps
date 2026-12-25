// The New task form (standard §7 New task), kept outside its page: what is typed survives a trip to a
// sign-in or to GitHub and back, and the home's task box hands its words over to it.

import { signal, Storage } from "nsh";
import { type AgentId, AGENTS, DEFAULT_AGENT, ownWorkspaces, session, takesClaudeKey, type Workspace, type WorkspaceForm } from "../hub";
import type { Branches } from "../repos";
import { cloud, computer, go, isAdmin } from "../store";

let nextRow = 0;
export const makeRow = () => {
  nextRow += 1;
  /** `branches` is the list for the repo named in `branchesFor` (M6-001c). */
  return { key: nextRow, repo: signal(""), branch: signal(""), issue: signal(""), branches: signal<Branches | null>(null), branchesFor: signal("") };
};
export type RepoRow = ReturnType<typeof makeRow>;
/** The form, kept outside the page (M7-012c) so a trip to the terminal for a sign-in, and back,
 * keeps what was typed. A visit from anywhere else starts it afresh. */
export const draft = {
  name: signal(""),
  rows: signal<RepoRow[]>([makeRow()]),
  prompt: signal(""),
  /** The workspace picked under "Sign-ins from", or "" for the page's own choice. */
  loginFrom: signal(""),
  agent: signal<AgentId>(DEFAULT_AGENT),
  /** oh-my-pi or Teumi on the Claude API key rather than ChatGPT (M4-009d). */
  claudeKey: signal(false),
  /** The copy this task starts as a full copy of (M4-013a), or "" for a clean one. */
  forkFrom: signal(""),
};
export const formOf = (): WorkspaceForm => ({
  name: draft.name(),
  repos: draft.rows().map((r) => ({ repo: r.repo(), branch: r.branch(), issue: r.issue() })),
  prompt: draft.prompt(),
  loginFrom: draft.loginFrom(),
  agent: draft.agent(),
  claudeKey: draft.claudeKey(),
  ...(draft.forkFrom() ? { forkFrom: draft.forkFrom() } : {}),
});
export function setForm(form: WorkspaceForm): void {
  draft.name.set(form.name);
  const rows = form.repos.map((r) => {
    const row = makeRow();
    row.repo.set(r.repo);
    row.branch.set(r.branch);
    row.issue.set(r.issue);
    return row;
  });
  draft.rows.set(rows.length > 0 ? rows : [makeRow()]);
  draft.prompt.set(form.prompt);
  draft.loginFrom.set(form.loginFrom);
  draft.agent.set(form.agent || DEFAULT_AGENT);
  draft.claudeKey.set(form.claudeKey === true);
  draft.forkFrom.set(form.forkFrom ?? "");
}
/** An empty form, but for what the last task here was made with. */
export const resetForm = () => {
  const last = lastTask();
  setForm({ name: "", repos: last.repo ? [{ repo: last.repo, branch: last.branch, issue: "" }] : [], prompt: "", loginFrom: "", agent: last.agent, claudeKey: last.claudeKey });
};

/** Set on the way out: the next New task keeps the form. */
let kept = false;
/** Set by the home's arrow: the next New task starts by itself once everything it needs is there. */
let starting = false;
export const keepForm = () => {
  kept = true;
};
/** What the page opened for: whether the form is kept, and whether to start by itself. */
export function takeOpening(): { kept: boolean; start: boolean } {
  const opening = { kept, start: starting };
  kept = false;
  starting = false;
  return opening;
}

/** Opens New task with `prompt` in it; `start` begins it as soon as it can; `like` is another task's
 * repos and agent, for one started again. */
export function openTask(prompt: string, start = false, like?: { repos: WorkspaceForm["repos"]; agent: AgentId }): void {
  resetForm();
  if (like) setForm({ ...formOf(), ...like });
  draft.prompt.set(prompt);
  kept = true;
  starting = start && !!prompt.trim();
  go({ name: "new-workspace" });
}

// ---- a full copy (M4-013a) ----

/** Whether the person may start a task as a full copy of `w`: an admin, of a copy of their own that
 * has started. (One that was stopped rather than put to sleep has no files left; the hub says so.) */
export const mayCopy = (w: Workspace | null | undefined): w is Workspace =>
  !!w && isAdmin() && w.run_state !== "queued" && ownWorkspaces([w], session()?.user?.id).length > 0;
/** What a person calls a copy: "Your computer", or its name. */
export const copyName = (id: string | null | undefined) =>
  id && id === computer()?.id ? "Your computer" : (cloud().find((w) => w.workspace_id === id)?.name ?? "another copy");

/** Opens New task as a full copy of `w`: its files, changes and installed tools come along. Its repos
 * go with it (so they get their GitHub access), not its issues: those were its own task's. The
 * sign-ins come from where `w` got its own, never from `w`: a borrowed ChatGPT sign-in can't be lent
 * on, and Your computer must stay the place the sign-ins are kept. */
export function openCopy(w: Workspace, agent: AgentId = lastTask().agent): void {
  resetForm();
  const repos = (w.repos ?? []).map((r) => ({ repo: r.repo, branch: r.branch ?? "", issue: "" }));
  const from = cloud().find((x) => x.workspace_id === w.login_from)?.workspace_id ?? "";
  setForm({
    ...formOf(),
    ...(repos.length > 0 ? { repos } : {}),
    agent,
    loginFrom: from,
    claudeKey: w.claude_api_key === true && takesClaudeKey(agent),
    forkFrom: w.workspace_id,
  });
  kept = true;
  starting = false;
  go({ name: "new-workspace" });
}

/** What the last task here was made with, offered again: the words are new, the rest rarely is. */
export type LastTask = { repo: string; branch: string; agent: AgentId; claudeKey: boolean };
const LAST_KEY = "laelaps.tasks.last";
export const lastTask = signal<LastTask>({ repo: "", branch: "", agent: DEFAULT_AGENT, claudeKey: false });
export async function loadLastTask(): Promise<void> {
  try {
    const last = JSON.parse((await Storage.getItem(LAST_KEY)) ?? "null") as Partial<LastTask> | null;
    if (!last) return;
    const text = (v: unknown) => (typeof v === "string" ? v.slice(0, 200) : "");
    lastTask.set({ repo: text(last.repo), branch: text(last.branch), agent: AGENTS.find((a) => a.id === last.agent)?.id ?? DEFAULT_AGENT, claudeKey: last.claudeKey === true });
  } catch {
    // Nothing kept that can be read: the defaults stand.
  }
}
export function keepLastTask(form: WorkspaceForm): void {
  const first = form.repos.find((r) => r.repo.trim());
  const last: LastTask = { repo: first?.repo.trim() ?? "", branch: first?.branch.trim() ?? "", agent: form.agent || DEFAULT_AGENT, claudeKey: form.claudeKey === true };
  lastTask.set(last);
  void Storage.setItem(LAST_KEY, JSON.stringify(last)).catch(() => {});
}

/** A task's short name from its words: "Fix the rate limit reset test. The…" is
 * "fix-the-rate-limit-reset". The hub allows letters, digits, spaces, `_`, `.` and `-`. */
export function nameFrom(prompt: string): string {
  const words = prompt
    .split(/[\n.!?]/)[0]!
    .toLowerCase()
    .replace(/['’]/g, "")
    .split(/[^\p{L}\p{N}]+/u)
    .filter(Boolean);
  let name = "";
  for (const word of words) {
    const next = name ? `${name}-${word}` : word;
    if (next.length > 32) break;
    name = next;
  }
  return name || (words[0] ?? "").slice(0, 32) || "task";
}

/** `name`, or `name-2`, `name-3`… when a copy here has it: a task's work branch is made from its
 * name, so two of one name would push to one branch. */
export function freeName(name: string, list: Pick<Workspace, "name">[]): string {
  const names = new Set(list.map((w) => w.name.toLowerCase()));
  if (!names.has(name.toLowerCase())) return name;
  let n = 2;
  while (names.has(`${name.toLowerCase()}-${n}`)) n += 1;
  return `${name}-${n}`;
}

/** A slash command typed after other words ("Just do a simple /init"): agents run one only when the
 * task starts with it, so the page says so. "" when there is none, or the task starts with one. A
 * path ("/usr/bin", "src/app") is not one. */
export function misplacedCommand(prompt: string): string {
  const text = prompt.trim();
  if (!text || text.startsWith("/")) return "";
  const found = /(?:^|\s)\/([a-z][a-z0-9-]{1,30})(?=$|[\s,.!?;:)])/i.exec(text);
  if (!found) return "";
  // "/init." at the very end is a command; "/etc/hosts" is a path (the look-ahead stops at "/").
  return found[1]!.toLowerCase();
}
