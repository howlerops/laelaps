// The next task (standard §7 Home, New task), kept outside the pages that show it: the home's box is its
// small view and New task the full one, so what is typed, attached and picked in one is there in the
// other, and it survives a trip to a sign-in or to GitHub and back (M7-019).

import { signal, Storage } from "nsh";
import { attachments, MAX_FILES } from "../attachments";
import { type AgentId, AGENTS, type BuildOf, DEFAULT_AGENT, ownWorkspaces, session, takesClaudeKey, type Workspace, type WorkspaceForm } from "../hub";
import type { Branches } from "../repos";
import { cloud, computer, go, isAdmin } from "../store";

let nextRow = 0;
export const makeRow = () => {
  nextRow += 1;
  /** `branches` is the list for the repo named in `branchesFor` (M6-001c). */
  return { key: nextRow, repo: signal(""), branch: signal(""), issue: signal(""), branches: signal<Branches | null>(null), branchesFor: signal("") };
};
export type RepoRow = ReturnType<typeof makeRow>;
/** The form, kept until its task has started (or the person signs out). */
export const draft = {
  name: signal(""),
  rows: signal<RepoRow[]>([makeRow()]),
  prompt: signal(""),
  /** The workspace picked under "Sign-ins from", or "" for the page's own choice. */
  loginFrom: signal(""),
  agent: signal<AgentId>(DEFAULT_AGENT),
  /** oh-my-pi or Teumi on the Claude API key rather than ChatGPT (M4-009d). */
  claudeKey: signal(false),
  /** M4-014f: the creator turned the credential check off for this workspace. */
  noCredentialCheck: signal(false),
  /** The photos and files that go with the words (M7-019). */
  files: attachments(),
  /** No repo on purpose: picked so, or the last task had none. */
  noRepo: signal(false),
  /** The copy this task starts as a full copy of (M4-013a), or "" for a clean one. */
  forkFrom: signal(""),
  /** The brief of an idea that this task builds (APP-002). */
  build: signal<BuildOf | null>(null),
};
export const formOf = (): WorkspaceForm => ({
  ...(draft.files.ready().length > 0 ? { files: draft.files.ready() } : {}),
  name: draft.name(),
  repos: draft.rows().map((r) => ({ repo: r.repo(), branch: r.branch(), issue: r.issue() })),
  prompt: draft.prompt(),
  loginFrom: draft.loginFrom(),
  agent: draft.agent(),
  claudeKey: draft.claudeKey(),
  noCredentialCheck: draft.noCredentialCheck(),
  ...(draft.forkFrom() ? { forkFrom: draft.forkFrom() } : {}),
  ...(draft.build() ? { build: draft.build()! } : {}),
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
  draft.build.set(form.build ?? null);
  draft.noCredentialCheck.set(form.noCredentialCheck === true);
  draft.files.restore(form.files ?? []);
  draft.noRepo.set(false);
}
/** Why the form can't start as it is, whichever view it is in; "" when it can. */
export function draftProblem(): string {
  const failed = draft.files.failed()[0];
  if (failed) return `${failed.name} didn't upload. Remove it or attach it again.`;
  if (draft.files.list().length > MAX_FILES) return `A task starts with at most ${MAX_FILES} files. Remove some, or send the rest once it is running.`;
  if (!draft.prompt().trim() && draft.files.list().length > 0) return "Write what you want done with it.";
  return "";
}
/** What somebody had typed when a build took the form. */
let aside: WorkspaceForm | null = null;
/** Clears the form for a build of an idea. What was typed there comes back with the next `resetForm`:
 * once the build has started, or when it did not. */
export function setAside(): void {
  const typed = formOf();
  if (!typed.build && (typed.prompt.trim() || typed.files)) aside = typed;
  setForm({ name: "", repos: [], prompt: "", loginFrom: "", agent: lastTask().agent, claudeKey: lastTask().claudeKey });
}
/** Why the last build of an idea did not start, for that idea's page. */
export const buildError = signal<{ idea: string; why: string } | null>(null);
/** Nothing of this person's stays on the device. */
export const clearForm = () => {
  aside = null;
  buildError.set(null);
  resetForm();
};
/** An empty form, but for what the last task here was made with. */
export const resetForm = () => {
  const typed = aside;
  aside = null;
  if (typed) return setForm(typed);
  const last = lastTask();
  setForm({ name: "", repos: last.repo ? [{ repo: last.repo, branch: last.branch, issue: "" }] : [], prompt: "", loginFrom: "", agent: last.agent, claudeKey: last.claudeKey });
  draft.noRepo.set(last.noRepo === true);
};

/** The task being started (screens/Starting): its words, files and agent for its page, and what the
 * start is on: its files going up, the sign-ins being read, or its copy being made. `asks`: what the
 * person has to say first, asked on that page; `answer` goes on with the same task. */
export type Launching = { prompt: string; files: string[]; agent: AgentId; title: string; at: number; step: "files" | "signin" | "copy"; asks?: "repo" | "signin"; answer?: () => void };
export const launching = signal<Launching | null>(null);
/** Why the last start did not go through, said where the form is shown next. */
export const launchError = signal("");

/** Goes to the box that starts a task: the home's, ready to type in. While a task is starting, that
 * one's page. Nobody is shown a form for it. */
export const boxWanted = signal(false);
export function openBox(): void {
  if (launching()) return go({ name: "starting" });
  boxWanted.set(true);
  go({ name: "home" });
}

/** Opens New task on the form as it is: what is in the home's box comes along. While a task is
 * starting, that one's page. */
export function openForm(): void {
  if (launching()) return go({ name: "starting" });
  go({ name: "new-workspace" });
}
/** Puts another task's words, repos and agent in the box, for one started again. */
export function openTaskLike(prompt: string, like: { repos: WorkspaceForm["repos"]; agent: AgentId }): void {
  if (!launching()) {
    resetForm();
    setForm({ ...formOf(), ...like, prompt });
  }
  openBox();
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
  if (!launching()) {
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
  }
  openForm();
}

/** What the last task here was made with, offered again: the words are new, the rest rarely is. */
export type LastTask = { repo: string; branch: string; agent: AgentId; claudeKey: boolean; noRepo?: boolean };
const LAST_KEY = "laelaps.tasks.last";
export const lastTask = signal<LastTask>({ repo: "", branch: "", agent: DEFAULT_AGENT, claudeKey: false });
export async function loadLastTask(): Promise<void> {
  try {
    const last = JSON.parse((await Storage.getItem(LAST_KEY)) ?? "null") as Partial<LastTask> | null;
    if (!last) return;
    const text = (v: unknown) => (typeof v === "string" ? v.slice(0, 200) : "");
    lastTask.set({ repo: text(last.repo), branch: text(last.branch), agent: AGENTS.find((a) => a.id === last.agent)?.id ?? DEFAULT_AGENT, claudeKey: last.claudeKey === true, noRepo: !text(last.repo) });
    resetForm();
  } catch {
    // Nothing kept that can be read: the defaults stand.
  }
}
export function keepLastTask(form: WorkspaceForm): void {
  const first = form.repos.find((r) => r.repo.trim());
  const last: LastTask = { repo: first?.repo.trim() ?? "", branch: first?.branch.trim() ?? "", agent: form.agent || DEFAULT_AGENT, claudeKey: form.claudeKey === true };
  lastTask.set({ ...last, noRepo: !last.repo });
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

/** `name`, or `name-2`, `name-3`… when a copy here has it: a task's work branch is made from its
 * name, so two of one name would push to one branch. */
export function freeName(name: string, list: Pick<Workspace, "name">[]): string {
  const names = new Set(list.map((w) => w.name.toLowerCase()));
  if (!names.has(name.toLowerCase())) return name;
  let n = 2;
  while (names.has(`${name.toLowerCase()}-${n}`)) n += 1;
  return `${name}-${n}`;
}
