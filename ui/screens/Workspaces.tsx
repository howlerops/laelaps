// Cloud workspaces (standard §7 Workspaces, M7-012a; client-api.md §5.18): the list, New workspace
// and a workspace's page. Enough for the owner to start cloud work and sign in to Claude Code from
// the phone; the checkpoint timeline, files, preview and a full terminal are M7-012.
//
//   Workspaces:      each workspace with its run state and repos; "New workspace" for admins.
//   New workspace:   "Sign-ins" first (M7-012c): Claude (Claude Code, on the Claude plan), ChatGPT
//                    (Codex, oh-my-pi, Teumi) and GitHub, each connected or not, with its action.
//                    The Claude and ChatGPT sign-ins live in one sign-in workspace (`home`, made by
//                    the first "Sign in"; started when it is not running); "Sign in" opens its
//                    terminal on `setup-token` or `codex-login` and comes back here, the form kept.
//                    GitHub: the connected accounts with "Connect GitHub", "Use another account",
//                    "Install on another account or org" and, where the app covers only some of an
//                    account's repos, "Add repos on GitHub" (the form is kept across the trip).
//                    Then a name, one or more repos (picked from the repos the connected GitHub
//                    accounts reach, M6-001c, or typed as owner/name; a branch from the repo's list
//                    or typed; an optional issue), an optional task prompt and the agent (M4-009a:
//                    Teumi, the default since M4-009f, sent with the task; Claude Code, oh-my-pi or
//                    Codex), with
//                    whether its sign-in is ready (M4-009d: oh-my-pi and Teumi can instead run Claude
//                    models on a Claude API key, saved once and never shown again; that workspace
//                    gets the key's binding and no sign-in copy). The sign-in workspace is `login_from`; "Sign-ins
//                    from" shows only when there are two to pick from. Repos bring the GitHub App
//                    (`github: "github_app"`); egress is always both `@claude-code` and `@openai`.
//                    A 429 is the account's queue: the workspace's page says its place.
//   A workspace:     its state, the task and its pull requests, the Claude Code programs of its
//                    terminal (sign in, save the sign-in for tasks, status) where it reaches
//                    Claude's hosts, the other agents' ChatGPT sign-ins (M4-009a: Codex, oh-my-pi,
//                    Teumi) where it reaches OpenAI's, and a new task here with any
//                    of them, its repos, Start for a queued or stopped one, and Archive behind a
//                    confirm dialog.
//
// The hub enforces every rule (admins create, start and archive; only a workspace's owner opens
// its terminal or copies its sign-in); the screens show its refusals in its own words.

import type { JSX } from "nsh";
import { cleanup, openUrl, signal, Storage, Text, untracked, View } from "nsh";
import { Input } from "nsh/base";
import { Button, ButtonRow, Dialog, Field, ListGroup, ListRow, Meta, Note, PaneBody, PaneHeader, SectionLabel, StatusDot } from "../components";
import { githubFailure, githubHere, githubNote, githubOffNote, signInOptions, startGithub } from "../github";
import {
  AGENT_SIGN_INS,
  type AgentId,
  agentLabel,
  AGENTS,
  agentSignins,
  ApiError,
  archiveWorkspace,
  claudeKeyLine,
  claudeKeyProblem,
  createWorkspace,
  DEFAULT_AGENT,
  getClaudeKey,
  getSignins,
  getWorkspace,
  HOME_NAME,
  homeName,
  hub,
  type KeyRead,
  listWorkspaces,
  ownWorkspaces,
  reaches,
  reachesClaude,
  reachesOpenAI,
  readDraft,
  saveClaudeKey,
  session,
  SIGNIN_PROGRAM,
  type SigninKind,
  signinHome,
  type Signins,
  signinSources,
  startedNote,
  startTask,
  startWorkspace,
  takesClaudeKey,
  type TerminalProgram,
  type ThreadLink,
  threadLinks,
  usesClaudeKey,
  type Workspace,
  type WorkspaceBody,
  workspaceBody,
  workspaceFailure,
  type WorkspaceForm,
  writeDraft,
} from "../hub";
import {
  branchChoices,
  type Branches,
  filterRepos,
  findRepo,
  type GithubRepo,
  githubLine,
  listBranches,
  listGithubRepos,
  partialInstallations,
  repoLine,
  type RepoList,
  repoListFailure,
} from "../repos";
import { age, type Status, workspacePresence } from "../status";
import { go, workspaceNote } from "../store";

const POLL_MS = 5000;
/** The workspace whose sign-in this device last copied, offered first next time. */
const LAST_LOGIN_KEY = "laelaps.workspaces.login_from";

/** Workspaces the screens have seen, for names (the sign-in picker, "Sign-in from"). */
const known = signal<Workspace[]>([]);

const isAdmin = () => ["admin", "owner"].includes(session()?.role ?? "");
const reposLine = (w: Workspace) => (w.repos ?? []).map((r) => r.repo).join(", ");
const nameOf = (id: string | null | undefined) => (id ? (known().find((w) => w.workspace_id === id)?.name ?? id) : "");

/** One label and value, as on a machine's page. */
function Fact(props: { label: string; value: string; testID?: string }) {
  return (
    <View testID={props.testID} class="ml-4 min-h-11 flex-row items-center gap-3 border-t border-border py-2 pr-4 first:border-t-0">
      <Text class="w-28 text-meta text-muted-foreground">{props.label}</Text>
      <Text class="flex-1 text-body text-foreground">{props.value}</Text>
    </View>
  );
}

/** The agent picker (a radio group of buttons): `picked` is shown chosen, a press picks another. */
function AgentPicker(props: { testID: string; picked: AgentId; onPick: (id: AgentId) => void }) {
  return (
    <View testID={props.testID} role="radiogroup" accessibilityLabel="Agent" class="flex-row flex-wrap gap-2">
      <Each of={AGENTS} key={(a) => a.id}>
        {(a) => (
          <Button
            testID={`${props.testID}-${a().id}`}
            size="sm"
            label={a().label}
            variant={props.picked === a().id ? "primary" : "secondary"}
            selected={props.picked === a().id}
            onPress={() => props.onPick(a().id)}
          />
        )}
      </Each>
    </View>
  );
}

/** A plain-words line for a failed or refused call (none for a 401: the app signs in again). */
const failure = (error: unknown) => (error instanceof ApiError && error.status === 401 ? "" : workspaceFailure(error));

// ---- the list ---------------------------------------------------------------------------------

export function Workspaces() {
  const list = signal<Workspace[]>([]);
  const message = signal("");
  const loaded = signal(false);
  let alive = true;
  const load = async () => {
    try {
      const next = await listWorkspaces();
      if (!alive) return;
      list.set(next);
      known.set(next);
      message.set("");
    } catch (error) {
      if (alive) message.set(failure(error));
    }
    if (alive) loaded.set(true);
  };
  void load();
  const timer = setInterval(() => void load(), POLL_MS);
  cleanup(() => {
    alive = false;
    clearInterval(timer);
  });
  return (
    <View testID="workspaces-page" class="flex-1">
      <PaneHeader
        title="Workspaces"
        subtitle="Cloud sandboxes that work from your repos"
        onBack={() => go({ name: "home" })}
        actions={
          <If when={isAdmin()}>
            <Button testID="workspace-new" size="sm" label="New workspace" onPress={() => go({ name: "new-workspace" })} />
          </If>
        }
      />
      <PaneBody measure="list">
        <If when={message()}>
          <Text testID="workspaces-message" class="text-body text-destructive">
            {message()}
          </Text>
        </If>
        <ListGroup testID="workspaces-list">
          <If when={loaded() && list().length === 0 && !message()}>
            <View class="px-4 py-3">
              <Note>No workspaces yet.</Note>
            </View>
          </If>
          <Each of={list()} key={(w) => w.workspace_id}>
            {(w) => {
              const presence = () => workspacePresence(w());
              return (
                <ListRow
                  testID={`workspace-${w().workspace_id}`}
                  row={{
                    title: w().name,
                    subtitle: [presence().label, reposLine(w())].filter(Boolean).join(" · "),
                    status: presence().status,
                    statusLabel: presence().label,
                    statusTestID: `workspace-state-${w().workspace_id}`,
                  }}
                  fields={["status", "title", "subtitle"]}
                  dim={!presence().online}
                  onPress={() => go({ name: "workspace", id: w().workspace_id })}
                />
              );
            }}
          </Each>
        </ListGroup>
        <If when={!isAdmin()}>
          <Meta class="px-4">Only admins can make, start or archive workspaces.</Meta>
        </If>
      </PaneBody>
    </View>
  );
}

// ---- New workspace ----------------------------------------------------------------------------

let nextRow = 0;
const makeRow = () => {
  nextRow += 1;
  /** `branches` is the list for the repo named in `branchesFor` (M6-001c). */
  return { key: nextRow, repo: signal(""), branch: signal(""), issue: signal(""), branches: signal<Branches | null>(null), branchesFor: signal("") };
};
type RepoRow = ReturnType<typeof makeRow>;
/** Repos offered under a row while what is typed is not one of them. */
const SUGGESTIONS = 5;
/** Branches offered under a row. */
const BRANCH_CHOICES = 6;
/** The New workspace form kept in storage for a GitHub connect (a full-page trip), M7-012c. */
const DRAFT_KEY = "laelaps.workspaces.draft";
/** The caller's own workspaces whose sign-ins the page reads, at most. */
const SIGNIN_READS = 12;
/** How long the page waits for a sign-in workspace to run, and how often it looks. */
const START_WAIT_MS = 90_000;
const START_POLL_MS = 1500;

/** The form, kept outside the page (M7-012c) so a trip to the terminal for a sign-in, and back,
 * keeps what was typed. A visit from anywhere else starts it afresh. */
const draft = {
  name: signal(""),
  rows: signal<RepoRow[]>([makeRow()]),
  prompt: signal(""),
  /** The workspace picked under "Sign-ins from", or "" for the page's own choice. */
  loginFrom: signal(""),
  agent: signal<AgentId>(DEFAULT_AGENT),
  /** oh-my-pi or Teumi on the Claude API key rather than ChatGPT (M4-009d). */
  claudeKey: signal(false),
};
/** Set on the way to the terminal: the next New workspace keeps the form. */
let keepDraft = false;
/** The sign-in the person went to the terminal for, checked once on the way back. */
let pendingSignin: { id: string; kind: SigninKind } | null = null;

const formOf = (): WorkspaceForm => ({
  name: draft.name(),
  repos: draft.rows().map((r) => ({ repo: r.repo(), branch: r.branch(), issue: r.issue() })),
  prompt: draft.prompt(),
  loginFrom: draft.loginFrom(),
  agent: draft.agent(),
  claudeKey: draft.claudeKey(),
});
function setForm(form: WorkspaceForm): void {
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
}
const resetForm = () => setForm({ name: "", repos: [], prompt: "", loginFrom: "", agent: DEFAULT_AGENT, claudeKey: false });

/** What a sign-in row shows: connected, not connected, still being read, or unreadable. */
type SigninState = "on" | "off" | "checking" | "unknown";
const STATE_LABEL: Record<SigninState, string> = { on: "Connected", off: "Not connected", checking: "Checking…", unknown: "Couldn't check" };
const STATE_DOT: Record<SigninState, Status> = { on: "done", off: "offline", checking: "idle", unknown: "failed" };
const KIND_NAME: Record<SigninKind, string> = { claude: "Claude", chatgpt: "ChatGPT" };
const KIND_ACTION: Record<SigninKind, string> = { claude: "Sign in to Claude", chatgpt: "Sign in with ChatGPT" };
/** A workspace's sign-ins as read: the answer, or still being read, or unreadable. */
type Read = Signins | "checking" | "unknown";

/** One row of New workspace's "Sign-ins": what it is for, its state, then its actions. */
function SigninRow(props: { testID: string; title: string; detail: string; state: SigninState; children?: JSX.Element }) {
  return (
    <View testID={props.testID} class="gap-2 border-t border-border p-3 first:border-t-0">
      <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1">
        <View class="min-w-40 flex-1 gap-0.5">
          <Text class="text-body font-medium text-foreground">{props.title}</Text>
          <Text class="text-meta text-muted-foreground">{props.detail}</Text>
        </View>
        <View class="flex-row items-center gap-1.5">
          <StatusDot status={STATE_DOT[props.state]} label={STATE_LABEL[props.state]} />
          <Text testID={`${props.testID}-state`} accessibilityLabel={`${props.title}: ${STATE_LABEL[props.state]}`} class="text-meta text-foreground">
            {STATE_LABEL[props.state]}
          </Text>
        </View>
      </View>
      {props.children}
    </View>
  );
}

export function NewWorkspace() {
  if (!keepDraft) resetForm();
  keepDraft = false;
  const returned = pendingSignin;
  pendingSignin = null;
  const { name, rows, prompt, loginFrom, agent, claudeKey } = draft;
  const me = session()?.user?.id ?? null;
  /** The org's workspaces, and this device's last sign-in source. */
  const list = signal<Workspace[]>([]);
  const last = signal<string | null>(null);
  /** The list has come back: until then the sign-ins read "Checking…". */
  const loaded = signal(false);
  /** The sign-ins of the caller's own workspaces, by id. */
  const reads = signal<Record<string, Read>>({});
  const message = signal("");
  const busy = signal(false);
  /** A sign-in on its way: what the page is doing ("Starting your sign-in workspace…"). */
  const signinStep = signal("");
  const signinKind = signal<SigninKind | "">("");
  const signinMessage = signal("");
  const signinNote = signal("");
  /** The repos the person's connected GitHub accounts reach (M6-001c), and why not when not. */
  const github = signal<RepoList | null>(null);
  const githubError = signal("");
  /** Whether "Connect GitHub" works here (the hub's own page, with GitHub on), else why not. */
  const linkReady = signal(false);
  const linkOff = signal("");
  const linkNote = signal("");
  /** The saved Claude API key (M4-009d), read once the key is chosen; the key typed (never kept
   * past its save) and whether it is being replaced. */
  const keyRead = signal<KeyRead>("idle");
  const keyText = signal("");
  const keyReplacing = signal(false);
  const keySaving = signal(false);
  const keyMessage = signal("");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const repoList = () => github()?.repos ?? [];
  const accounts = () => github()?.accounts ?? [];

  // ---- the sign-ins ----
  const answered = (): Record<string, Signins | undefined> => {
    const out: Record<string, Signins | undefined> = {};
    for (const [id, read] of Object.entries(reads())) if (typeof read === "object") out[id] = read;
    return out;
  };
  const home = () => signinHome(list(), me, last(), answered());
  /** Where this workspace's sign-ins come from: the one picked, if still the caller's, else the home. */
  const source = () => {
    const picked = loginFrom();
    return picked && ownWorkspaces(list(), me).some((w) => w.workspace_id === picked) ? picked : home();
  };
  const sourceOf = () => list().find((w) => w.workspace_id === source()) ?? null;
  const sources = () => signinSources(list(), me, source(), answered());
  const stateOf = (kind: SigninKind): SigninState => {
    if (!loaded()) return "checking";
    const id = source();
    if (!id) return "off";
    const read = reads()[id];
    if (read === undefined || read === "checking") return "checking";
    if (read === "unknown") return "unknown";
    return read[kind] ? "on" : "off";
  };
  const githubState = (): SigninState => {
    if (!github()) return "checking";
    return accounts().some((a) => a.connected) ? "on" : "off";
  };
  const readSignins = async (id: string): Promise<Signins | null> => {
    reads.set({ ...reads(), [id]: "checking" });
    try {
      const answer = await getSignins(id);
      if (alive) reads.set({ ...reads(), [id]: answer });
      return answer;
    } catch {
      if (alive) reads.set({ ...reads(), [id]: "unknown" });
      return null;
    }
  };
  const listed = (w: Workspace) => {
    const next = [...list().filter((x) => x.workspace_id !== w.workspace_id), w];
    list.set(next);
    known.set(next);
  };

  // ---- GitHub ----
  /** Loads the branches of the repo a row names, once per repo; the default goes in an empty
   * branch field. */
  const loadBranches = (row: RepoRow, repo: GithubRepo) => {
    if (row.branchesFor() === repo.repo) return;
    row.branchesFor.set(repo.repo);
    row.branches.set(null);
    if (!row.branch() && repo.default_branch) row.branch.set(repo.default_branch);
    void listBranches(repo.repo).then(
      (branches) => {
        // Kept even when the page was left meanwhile: the row is the form's, kept for the way back.
        if (row.branchesFor() !== repo.repo) return;
        row.branches.set(branches);
        if (!row.branch() && branches.default_branch) row.branch.set(branches.default_branch);
      },
      () => {},
    );
  };
  /** Each row whose repo is one of the connected accounts' gets its branches. */
  const loadAllBranches = () => {
    for (const row of rows()) {
      const found = findRepo(repoList(), row.repo());
      if (found) loadBranches(row, found);
    }
  };
  void listGithubRepos().then(
    (repos) => {
      if (!alive) return;
      github.set(repos);
      loadAllBranches();
    },
    (error) => {
      if (!alive) return;
      github.set({ accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false });
      githubError.set(repoListFailure(error));
    },
  );
  if (githubHere(hub())) {
    void signInOptions().then((options) => {
      if (!alive) return;
      linkReady.set(options.github);
      linkOff.set(options.github ? "" : githubOffNote(options));
    });
  } else {
    const at = (hub() ?? "").replace(/^https?:\/\//, "");
    linkOff.set(at ? `Connect GitHub accounts on the hub's own web page, ${at}.` : "Connect GitHub accounts on the hub's own web page.");
  }
  /** Connects a GitHub account (GitHub's account picker when one is connected already). The page
   * leaves for GitHub, so the form is kept in storage first, and restored on the return here. */
  const connect = () => {
    githubNote.set("");
    linkNote.set("");
    void (async () => {
      await Storage.setItem(DRAFT_KEY, writeDraft(formOf(), Date.now()));
      try {
        await startGithub(hub() ?? "", true, { selectAccount: accounts().length > 0, back: "new-workspace" });
      } catch (error) {
        await Storage.removeItem(DRAFT_KEY);
        if (alive) linkNote.set(githubFailure(error));
      }
    })();
  };
  const open = (url: string | null | undefined) => {
    if (url) void openUrl(url).catch(() => {});
  };
  const typeRepo = (row: RepoRow, text: string) => {
    row.repo.set(text);
    const found = findRepo(repoList(), text);
    if (found) loadBranches(row, found);
  };
  const pick = (row: RepoRow, repo: GithubRepo) => {
    row.repo.set(repo.repo);
    if (row.branchesFor() !== repo.repo) row.branch.set("");
    loadBranches(row, repo);
  };

  // ---- loading ----
  void (async () => {
    try {
      const [all, lastId, kept] = await Promise.all([listWorkspaces(), Storage.getItem(LAST_LOGIN_KEY), Storage.getItem(DRAFT_KEY)]);
      if (!alive) return;
      // Back from GitHub: the form as it was, once.
      if (kept) {
        await Storage.removeItem(DRAFT_KEY);
        const form = readDraft(kept, Date.now());
        if (form) {
          setForm(form);
          loadAllBranches();
        }
      }
      known.set(all);
      list.set(all);
      last.set(lastId);
      loaded.set(true);
      // The home and the picked one first, then the caller's others (some, for the chooser).
      const ids = [returned?.id ?? "", signinHome(all, me, lastId, {}), loginFrom(), ...ownWorkspaces(all, me).map((w) => w.workspace_id)].filter(Boolean);
      const unique = [...new Set(ids)].filter((id) => all.some((w) => w.workspace_id === id)).slice(0, SIGNIN_READS);
      await Promise.all(unique.map((id) => readSignins(id)));
      if (!alive || !returned) return;
      // Back from the terminal: did the sign-in take?
      const read = reads()[returned.id];
      if (typeof read !== "object") return;
      if (read[returned.kind]) signinNote.set(`${KIND_NAME[returned.kind]} connected.`);
      else signinMessage.set(`${KIND_NAME[returned.kind]} sign-in didn't finish. Try again.`);
    } catch (error) {
      if (!alive) return;
      message.set(failure(error));
      loaded.set(true);
    }
  })();

  // ---- signing in ----
  const pause = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));
  /** Waits for the workspace to run; false when it does not in time (or the page is gone). */
  const waitRunning = async (id: string): Promise<boolean> => {
    const until = Date.now() + START_WAIT_MS;
    while (alive && Date.now() < until) {
      await pause(START_POLL_MS);
      if (!alive) return false;
      const w = await getWorkspace(id).catch(() => null);
      if (w) listed(w);
      if (w?.run_state === "running") return true;
    }
    return false;
  };
  /** Opens the sign-in of `kind` in the sign-in workspace's terminal: makes that workspace first
   * when there is none that can reach the sign-in, and starts it when it is not running. */
  const signIn = async (kind: SigninKind) => {
    if (signinStep()) return;
    signinMessage.set("");
    signinNote.set("");
    signinKind.set(kind);
    const stop = (text: string) => {
      if (!alive) return;
      signinStep.set("");
      signinKind.set("");
      if (text) signinMessage.set(text);
    };
    try {
      let target = sourceOf();
      if (!target || !reaches(kind, target)) {
        const made = homeName(list());
        signinStep.set(`Making your sign-in workspace, ${made}…`);
        const built = workspaceBody({ name: made, repos: [], prompt: "", loginFrom: "" });
        if ("error" in built) return stop(built.error);
        const result = await createWorkspace(built.body);
        if (!alive) return;
        if (result.workspace) {
          listed(result.workspace);
          loginFrom.set(result.workspace.workspace_id);
        }
        if (result.kind === "queued" || !result.workspace) return stop(startedNote(result));
        target = result.workspace;
        loginFrom.set(target.workspace_id);
        reads.set({ ...reads(), [target.workspace_id]: { claude: false, chatgpt: false, checked_at: null } });
      }
      if (target.run_state !== "running") {
        signinStep.set("Starting your sign-in workspace…");
        const result = await startWorkspace(target.workspace_id).catch((error: unknown) => {
          // Already running since the list was read: go on.
          if (error instanceof ApiError && error.status === 409 && /already running/.test(error.message)) return null;
          throw error;
        });
        if (!alive) return;
        if (result?.workspace) listed(result.workspace);
        if (result?.kind === "queued") return stop(startedNote(result));
        const running = result === null || result.workspace?.run_state === "running";
        if (!running && !(await waitRunning(target.workspace_id))) {
          return stop(alive ? "Your sign-in workspace didn't start in time. Try again in a minute." : "");
        }
      }
      if (!alive) return;
      pendingSignin = { id: target.workspace_id, kind };
      keepDraft = true;
      go({ name: "terminal", id: target.workspace_id, program: SIGNIN_PROGRAM[kind], back: "new-workspace" });
    } catch (error) {
      stop(failure(error) || "Could not start the sign-in. Try again.");
    }
  };
  const signinButton = (kind: SigninKind, testID: string) => (
    <Button
      testID={testID}
      size="sm"
      class="self-start"
      variant={stateOf(kind) === "on" ? "ghost" : "primary"}
      label={stateOf(kind) === "on" ? "Sign in again" : KIND_ACTION[kind]}
      busy={signinKind() === kind && !!signinStep()}
      disabled={!!signinStep() || !loaded()}
      onPress={() => void signIn(kind)}
    />
  );

  // ---- the Claude API key (M4-009d) ----
  const onKey = () => usesClaudeKey({ agent: agent(), claudeKey: claudeKey() });
  const readKey = async () => {
    if (keyRead() === "checking") return;
    keyRead.set("checking");
    try {
      const saved = await getClaudeKey();
      if (alive) keyRead.set({ saved });
    } catch {
      if (alive) keyRead.set("unknown");
    }
  };
  const chooseKey = (on: boolean) => {
    claudeKey.set(on);
    message.set("");
    if (on && keyRead() === "idle") void readKey();
  };
  const keySaved = () => {
    const read = keyRead();
    return typeof read === "object" && !!read.saved;
  };
  const saveKey = async () => {
    if (keySaving()) return;
    const problem = claudeKeyProblem(keyText());
    if (problem) {
      keyMessage.set(problem);
      return;
    }
    keyMessage.set("");
    keySaving.set(true);
    try {
      const saved = await saveClaudeKey(keyText());
      if (!alive) return;
      keyText.set("");
      keyReplacing.set(false);
      keyRead.set({ saved });
    } catch (error) {
      if (alive) keyMessage.set(failure(error) || "Could not save the key. Try again.");
    }
    if (alive) keySaving.set(false);
  };
  // A form kept from before (a trip to GitHub) that was on the key reads it again.
  if (onKey()) void readKey();

  // ---- creating ----
  const needs = () => agentSignins(agent());
  const heldSignin = (held: Signins | null) => !!held && needs().some((kind) => held[kind]);
  const signinReady = (): SigninKind | SigninState => {
    const states = needs().map((kind) => [kind, stateOf(kind)] as const);
    if (states.some(([, state]) => state === "checking")) return "checking";
    // The copied Claude token wins for oh-my-pi and Teumi when both sign-ins are there.
    if (states.some(([kind, state]) => kind === "claude" && state === "on")) return "claude";
    if (states.some(([kind, state]) => kind === "chatgpt" && state === "on")) return "chatgpt";
    if (states.some(([, state]) => state === "unknown")) return "unknown";
    return "off";
  };
  /** Sends the create and opens the workspace (a 429: says its place here). */
  const create = async (body: WorkspaceBody) => {
    message.set("");
    busy.set(true);
    try {
      const result = await createWorkspace(body);
      if (body.login_from) await Storage.setItem(LAST_LOGIN_KEY, body.login_from);
      const id = result.workspace?.workspace_id;
      if (id) {
        resetForm();
        workspaceNote.set({ id, text: startedNote(result) });
        go({ name: "workspace", id });
        return;
      }
      message.set(startedNote(result));
    } catch (error) {
      if (alive) message.set(failure(error));
    }
    if (alive) busy.set(false);
  };
  const submit = async () => {
    if (busy()) return;
    const hasTask = !!prompt().trim();
    if (onKey()) {
      // On the key: no sign-in is copied or borrowed. Unread (the hub could not say): send it,
      // and the hub checks the key is there.
      const read = keyRead();
      if (typeof read === "object" && !read.saved) {
        message.set("Save your Claude API key first, or pick ChatGPT for this agent.");
        return;
      }
      const built = workspaceBody({ ...formOf(), loginFrom: "", agent: agent(), claudeKey: true });
      if ("error" in built) {
        message.set(built.error);
        return;
      }
      return create(built.body);
    }
    const from = source();
    const read = from ? reads()[from] : undefined;
    const held = typeof read === "object" ? read : null;
    // Tasks copy the sign-ins from the sign-in workspace: Claude Code needs the Claude one, the
    // others the ChatGPT one. Unread (the hub could not say): send it, and the hub checks.
    if (hasTask && (!from || (held && !heldSignin(held)))) {
      const kind = needs()[0]!;
      message.set(
        needs().length === 1
          ? `${agentLabel(agent())} needs your ${KIND_NAME[kind]} sign-in first: press ${KIND_ACTION[kind]} above.`
          : `${agentLabel(agent())} needs your Claude or ChatGPT sign-in first: press ${KIND_ACTION.claude} or ${KIND_ACTION.chatgpt} above.`,
      );
      return;
    }
    const copy = !from ? "" : !held ? from : hasTask ? from : held.claude || held.chatgpt ? from : "";
    const built = workspaceBody({ ...formOf(), loginFrom: copy, agent: agent(), claudeKey: false });
    if ("error" in built) {
      message.set(built.error);
      return;
    }
    return create(built.body);
  };
  const removeRow = (key: number) => {
    const left = rows().filter((r) => r.key !== key);
    rows.set(left.length > 0 ? left : [makeRow()]);
  };
  const leave = () => {
    resetForm();
    go({ name: "workspaces" });
  };
  const choice = (w: Workspace) => (
    <Button
      testID={`login-from-${w.workspace_id}`}
      size="sm"
      label={w.name}
      variant={source() === w.workspace_id ? "primary" : "secondary"}
      selected={source() === w.workspace_id}
      onPress={() => loginFrom.set(w.workspace_id)}
    />
  );
  return (
    <View testID="new-workspace-page" class="flex-1">
      <PaneHeader title="New workspace" subtitle="A cloud sandbox from your repos, with a task if you like" onBack={leave} />
      <PaneBody measure="form">
        <View testID="signins" class="gap-2">
          <SectionLabel>Sign-ins</SectionLabel>
          <View class="rounded-lg bg-card">
            <SigninRow testID="signin-claude" title="Claude" detail="Claude Code, on your Claude plan" state={stateOf("claude")}>
              {signinButton("claude", "signin-claude-go")}
            </SigninRow>
            <SigninRow testID="signin-chatgpt" title="ChatGPT" detail="Codex, oh-my-pi and Teumi" state={stateOf("chatgpt")}>
              {signinButton("chatgpt", "signin-chatgpt-go")}
            </SigninRow>
            <SigninRow testID="signin-github" title="GitHub" detail="Your repos" state={githubState()}>
              <View testID="github-accounts" class="gap-2">
                <If when={githubNote()}>
                  <Text testID="github-note" class="text-meta text-foreground">
                    {githubNote()}
                  </Text>
                </If>
                <If when={accounts().length > 0}>
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Each of={accounts()} key={(a) => a.id}>
                      {(a) => (
                        <Text testID={`github-account-${a().login}`} class="rounded-full bg-raised px-3 py-1 text-meta text-foreground">
                          {a().connected ? `@${a().login}` : `@${a().login} · reconnect`}
                        </Text>
                      )}
                    </Each>
                  </View>
                </If>
                <If when={githubLine(github(), githubError())}>
                  <Meta testID="github-line">{githubLine(github(), githubError())}</Meta>
                </If>
                <View class="flex-row flex-wrap gap-2">
                  <If when={linkReady()}>
                    <Button
                      testID="github-connect"
                      size="sm"
                      variant={accounts().length > 0 ? "secondary" : "primary"}
                      label={accounts().length > 0 ? "Use another account" : "Connect GitHub"}
                      onPress={connect}
                    />
                  </If>
                  <If when={!!github()?.install_url}>
                    <Button testID="github-install" size="sm" variant="ghost" label="Install on another account or org" onPress={() => open(github()?.install_url)} />
                  </If>
                  <Each of={github() ? partialInstallations(github()!) : []} key={(i) => String(i.id)}>
                    {(i) => <Button testID={`github-manage-${i().owner}`} size="sm" variant="ghost" label={`Add ${i().owner} repos on GitHub`} onPress={() => open(i().manage_url)} />}
                  </Each>
                </View>
                <If when={!linkReady() && linkOff()}>
                  <Meta testID="github-link-off">{linkOff()}</Meta>
                </If>
                <If when={linkNote()}>
                  <Text testID="github-link-message" class="text-meta text-destructive">
                    {linkNote()}
                  </Text>
                </If>
              </View>
            </SigninRow>
          </View>
          <If when={signinStep()}>
            <Text testID="signin-progress" class="text-body text-foreground">
              {signinStep()}
            </Text>
          </If>
          <If when={signinMessage()}>
            <Text testID="signin-message" class="text-body text-destructive">
              {signinMessage()}
            </Text>
          </If>
          <If when={signinNote()}>
            <Text testID="signin-note" class="text-body text-foreground">
              {signinNote()}
            </Text>
          </If>
          <Meta testID="signin-home">
            {sourceOf()
              ? `Your Claude and ChatGPT sign-ins are kept in the workspace ${sourceOf()!.name}; new workspaces copy them for their tasks.`
              : `Your Claude and ChatGPT sign-ins are kept in a workspace of their own, ${HOME_NAME}, made when you first sign in.`}
          </Meta>
          <If when={sources().length > 1}>
            <View class="gap-2">
              <Text class="text-meta font-medium text-muted-foreground">Sign-ins from</Text>
              <View testID="login-from" role="radiogroup" accessibilityLabel="Sign-ins from" class="flex-row flex-wrap gap-2">
                <Each of={sources()} key={(w) => w.workspace_id}>
                  {(w) => choice(w())}
                </Each>
              </View>
            </View>
          </If>
        </View>

        <Field testID="workspace-name" label="Name" value={name()} onChange={(v) => name.set(v)} placeholder="pricing-page" />

        <View class="gap-3">
          <SectionLabel>Repos</SectionLabel>
          <Each of={rows()} key={(r) => r.key}>
            {(r) => {
              // Test ids by place (repo-1, repo-2, …), the same in every run.
              const at = () => rows().indexOf(r()) + 1;
              const picked = () => findRepo(repoList(), r().repo());
              const suggestions = () => (picked() ? [] : filterRepos(repoList(), r().repo(), SUGGESTIONS));
              // The branch list, filtered by a typed branch that is not one of them yet.
              const branches = () => {
                const branchList = picked() && r().branchesFor() === picked()!.repo ? r().branches() : null;
                return branchChoices(branchList, branchList?.branches.includes(r().branch()) ? "" : r().branch(), BRANCH_CHOICES);
              };
              return (
                <View testID={`repo-row-${at()}`} class="gap-2 rounded-lg bg-card p-3">
                  <Field
                    testID={`repo-${at()}`}
                    label="Repo"
                    value={r().repo()}
                    onChange={(v) => typeRepo(r(), v)}
                    placeholder={repoList().length > 0 ? "Search your repos, or owner/name" : "owner/name"}
                    keyboardType="url"
                    mono
                  />
                  <If when={!!picked()}>
                    <Meta testID={`repo-info-${at()}`}>{picked() ? repoLine(picked()!) : ""}</Meta>
                  </If>
                  <If when={suggestions().length > 0}>
                    <ListGroup testID={`repo-options-${at()}`}>
                      <Each of={suggestions()} key={(s) => s.repo}>
                        {(s) => (
                          <ListRow
                            testID={`repo-option-${at()}-${s().owner}-${s().name}`}
                            row={{ title: s().repo, subtitle: repoLine(s()) }}
                            fields={["title", "subtitle"]}
                            onPress={() => pick(r(), s())}
                          />
                        )}
                      </Each>
                    </ListGroup>
                  </If>
                  <View class="flex-row gap-2">
                    <Field class="flex-1" testID={`repo-branch-${at()}`} label="Branch (optional)" value={r().branch()} onChange={(v) => r().branch.set(v)} placeholder="main" keyboardType="url" mono />
                    <Field class="w-28" testID={`repo-issue-${at()}`} label="Issue (optional)" value={r().issue()} onChange={(v) => r().issue.set(v)} placeholder="42" mono />
                  </View>
                  <If when={branches().length > 0}>
                    <View testID={`repo-branches-${at()}`} role="radiogroup" accessibilityLabel="Branch" class="flex-row flex-wrap gap-2">
                      <Each of={branches()} key={(b) => b}>
                        {(b) => (
                          <Button
                            testID={`repo-branch-${at()}-pick-${b()}`}
                            size="sm"
                            label={b() === picked()?.default_branch ? `${b()} (default)` : b()}
                            variant={r().branch() === b() ? "primary" : "secondary"}
                            selected={r().branch() === b()}
                            onPress={() => r().branch.set(b())}
                          />
                        )}
                      </Each>
                    </View>
                  </If>
                  <If when={rows().length > 1}>
                    <Button testID={`repo-remove-${at()}`} variant="ghost" size="sm" label="Remove this repo" class="self-start" onPress={() => removeRow(r().key)} />
                  </If>
                </View>
              );
            }}
          </Each>
          <Button testID="repo-add" size="sm" label="Add a repo" icon="plus" class="self-start" onPress={() => rows.set([...rows(), makeRow()])} />
          <Meta>Repos are cloned with the Laelaps GitHub App, and only repos one of your connected GitHub accounts can push to. Each changed repo gets one draft pull request.</Meta>
        </View>

        <View class="gap-1.5">
          <Text class="text-meta font-medium text-muted-foreground">Task (optional)</Text>
          <Input
            testID="workspace-prompt"
            multiline
            value={prompt()}
            onChange={(e: { value: string }) => prompt.set(e.value)}
            placeholder={`What should ${agentLabel(agent())} do?`}
            accessibilityLabel="Task"
            class="min-h-24 rounded-md border border-border bg-raised px-3 py-2 text-body text-foreground placeholder:text-muted-foreground focus:border-border-strong max-wide:text-input"
          />
        </View>

        <View class="gap-2">
          <Text class="text-meta font-medium text-muted-foreground">Agent</Text>
          <AgentPicker
            testID="workspace-agent"
            picked={agent()}
            onPick={(id) => {
              agent.set(id);
              if (claudeKey() && takesClaudeKey(id) && keyRead() === "idle") void readKey();
            }}
          />
          <If when={takesClaudeKey(agent())}>
            <View testID="workspace-models" role="radiogroup" accessibilityLabel="Models" class="flex-row flex-wrap gap-2">
              <Button
                testID="models-chatgpt"
                size="sm"
                label="Claude plan or ChatGPT"
                variant={onKey() ? "secondary" : "primary"}
                selected={!onKey()}
                onPress={() => chooseKey(false)}
              />
              <Button
                testID="models-claude-key"
                size="sm"
                label="Claude models with an API key (billed per use by Anthropic)"
                variant={onKey() ? "primary" : "secondary"}
                selected={onKey()}
                onPress={() => chooseKey(true)}
              />
            </View>
          </If>
          <If when={onKey()}>
            <View testID="claude-key" class="gap-2">
              <Text testID="claude-key-state" class={typeof keyRead() === "object" && !keySaved() ? "text-meta text-attention" : "text-meta text-muted-foreground"}>
                {claudeKeyLine(keyRead())}
              </Text>
              <If when={typeof keyRead() === "object" && (!keySaved() || keyReplacing())}>
                <View class="gap-2">
                  <Input
                    testID="claude-key-input"
                    value={keyText()}
                    onChange={(e: { value: string }) => keyText.set(e.value)}
                    onSubmit={() => void saveKey()}
                    masked
                    autoComplete="off"
                    autoCorrect={false}
                    autoCapitalize="none"
                    placeholder="sk-ant-api03-…"
                    accessibilityLabel="Claude API key"
                    class="h-9 max-wide:h-11 rounded-md border border-border bg-raised px-3 font-mono text-body max-wide:text-input text-foreground placeholder:text-muted-foreground focus:border-border-strong"
                  />
                  <View class="flex-row flex-wrap gap-2">
                    <Button testID="claude-key-save" size="sm" variant="primary" label="Save key" busy={keySaving()} disabled={keySaving()} onPress={() => void saveKey()} />
                    <If when={keyReplacing()}>
                      <Button
                        testID="claude-key-keep"
                        size="sm"
                        variant="ghost"
                        label="Keep the saved key"
                        onPress={() => {
                          keyReplacing.set(false);
                          keyText.set("");
                          keyMessage.set("");
                        }}
                      />
                    </If>
                  </View>
                </View>
              </If>
              <If when={keySaved() && !keyReplacing()}>
                <Button testID="claude-key-replace" size="sm" variant="ghost" class="self-start" label="Replace the key" onPress={() => keyReplacing.set(true)} />
              </If>
              <If when={keyMessage()}>
                <Text testID="claude-key-message" class="text-meta text-destructive">
                  {keyMessage()}
                </Text>
              </If>
              <Meta testID="claude-key-note">
                {`${agentLabel(agent())} runs Claude models on your Claude API key, billed per use by Anthropic. This never uses your Claude plan: Claude Code needs the Claude sign-in instead. A workspace on the key copies and borrows none of your sign-ins, and Claude Code's sign-in is off in it.`}
              </Meta>
            </View>
          </If>
          <If when={!onKey()}>
            <View testID="agent-signin" class="gap-2">
              <Text testID="agent-signin-line" class={signinReady() === "off" ? "text-meta text-attention" : "text-meta text-muted-foreground"}>
                {signinReady() === "claude" || signinReady() === "chatgpt"
                  ? `Ready: ${agentLabel(agent())} runs on your ${signinReady() === "claude" ? "Claude plan" : "ChatGPT"} sign-in.`
                  : signinReady() === "off"
                    ? `${agentLabel(agent())} needs your ${needs().map((kind) => KIND_NAME[kind]).join(" or ")} sign-in.`
                    : signinReady() === "unknown"
                      ? `Could not check your ${needs().map((kind) => KIND_NAME[kind]).join(" or ")} sign-in; the hub checks it when you create.`
                      : `Checking your ${needs().map((kind) => KIND_NAME[kind]).join(" or ")} sign-in…`}
              </Text>
              {() => (signinReady() === "off" ? signinButton(needs().includes("claude") && needs().length > 1 ? "claude" : needs()[0]!, "agent-signin-go") : null)}
            </View>
          </If>
          <Meta>Every new workspace reaches both Claude's and OpenAI's hosts, so either sign-in works there. The agent picks only what runs the task.</Meta>
        </View>

        <If when={message()}>
          <Text testID="new-workspace-message" class="text-body text-destructive">
            {message()}
          </Text>
        </If>
        <ButtonRow>
          <Button testID="workspace-create" variant="primary" label="Create workspace" busy={busy()} disabled={busy()} onPress={() => void submit()} />
          <Button testID="workspace-cancel" variant="ghost" label="Cancel" onPress={leave} />
        </ButtonRow>
      </PaneBody>
    </View>
  );
}

// ---- a workspace ------------------------------------------------------------------------------

const PROGRAMS: { program: TerminalProgram; title: string; detail: string }[] = [
  { program: "login", title: "Sign in to Claude", detail: "Claude Code's own sign-in, with your Claude account" },
  { program: "setup-token", title: "Save sign-in for tasks", detail: "A one-year sign-in that tasks and new workspaces copy" },
  { program: "status", title: "Sign-in status", detail: "Which sign-in Claude Code uses here, and until when" },
];

export function WorkspacePage(props: { id: string }) {
  const workspace = signal<Workspace | null>(null);
  const links = signal<ThreadLink[]>([]);
  const loaded = signal(false);
  const loadError = signal("");
  const message = signal("");
  const note = signal(untracked(() => (workspaceNote()?.id === props.id ? workspaceNote()!.text : "")));
  workspaceNote.set(null);
  const busy = signal(false);
  const archiving = signal(false);
  const taskAgent = signal<AgentId | "">("");
  const taskPrompt = signal("");
  const taskMessage = signal("");
  const taskBusy = signal(false);
  let alive = true;
  const load = async () => {
    try {
      const w = await getWorkspace(props.id);
      if (!alive) return;
      workspace.set(w);
      loadError.set("");
      if (w.launch_thread_id) {
        const found = await threadLinks(w.launch_thread_id).catch(() => null);
        if (alive && found) links.set(found);
      }
    } catch (error) {
      if (alive) loadError.set(failure(error));
    }
    if (alive) loaded.set(true);
  };
  void load();
  if (known().length === 0) void listWorkspaces().then((list) => known.set(list)).catch(() => {});
  const timer = setInterval(() => void load(), POLL_MS);
  cleanup(() => {
    alive = false;
    clearInterval(timer);
  });
  const start = async () => {
    if (busy()) return;
    busy.set(true);
    message.set("");
    note.set("");
    try {
      const result = await startWorkspace(props.id);
      if (!alive) return;
      note.set(startedNote(result));
      if (result.workspace) workspace.set(result.workspace);
    } catch (error) {
      if (alive) message.set(failure(error));
    }
    if (!alive) return;
    busy.set(false);
    void load();
  };
  const archive = async () => {
    if (busy()) return;
    busy.set(true);
    message.set("");
    try {
      await archiveWorkspace(props.id);
      archiving.set(false);
      go({ name: "workspaces" });
      return;
    } catch (error) {
      if (alive) message.set(failure(error));
    }
    if (!alive) return;
    archiving.set(false);
    busy.set(false);
  };
  /** On a Claude API key (M4-009d): Claude Code's sign-in is off here, and oh-my-pi and Teumi run
   * Claude models on the key. */
  const onKey = () => workspace()?.claude_api_key === true;
  /** The agent a new task here runs when none is picked: Teumi (M4-009f), which runs on the
   * Claude plan's sign-in, the ChatGPT one or the Claude API key. */
  const pickedAgent = (): AgentId => taskAgent() || DEFAULT_AGENT;
  const newTask = async () => {
    const w = workspace();
    if (taskBusy() || !w) return;
    taskBusy.set(true);
    taskMessage.set("");
    try {
      const thread = await startTask(w, pickedAgent(), taskPrompt());
      if (!alive) return;
      taskPrompt.set("");
      go({ name: "thread", id: thread });
      return;
    } catch (error) {
      if (alive) taskMessage.set(error instanceof ApiError && error.status === 0 ? error.message : failure(error));
    }
    if (alive) taskBusy.set(false);
  };
  const presence = () => workspacePresence(workspace() ?? undefined);
  const running = () => workspace()?.run_state === "running";
  const created = () => {
    const at = age(workspace()?.created_at);
    return at ? (at === "now" ? "Just now" : `${at} ago`) : "";
  };
  return (
    <View testID={`workspace-page-${props.id}`} class="flex-1">
      <PaneHeader
        title={workspace()?.name ?? (loaded() ? "Unknown workspace" : "Loading…")}
        subtitle={[presence().label, workspace()?.instance].filter(Boolean).join(" · ")}
        badge={<StatusDot testID={`workspace-presence-${props.id}`} status={presence().status} label={presence().label} />}
        onBack={() => go({ name: "workspaces" })}
        actions={
          <If when={isAdmin() && !!workspace() && !running()}>
            <Button testID="workspace-start" size="sm" label="Start" disabled={busy()} onPress={() => void start()} />
          </If>
        }
      />
      <PaneBody measure="list">
        <If when={note()}>
          <Text testID="workspace-note" class="text-body text-foreground">
            {note()}
          </Text>
        </If>
        <If when={message() || loadError()}>
          <Text testID="workspace-message" class="text-body text-destructive">
            {message() || loadError()}
          </Text>
        </If>

        <ListGroup
          label="Claude Code"
          testID="workspace-claude"
          footer={<Meta class="px-4">Only the person who made this workspace can open these. Sign in first, then save the sign-in for tasks.</Meta>}
        >
          <If when={onKey()}>
            <View class="px-4 py-3">
              <Note testID="workspace-claude-key">
                This workspace runs Claude models on your Claude API key (oh-my-pi and Teumi, billed per use by Anthropic), so Claude Code's sign-in is off here. Claude Code runs on the Claude plan in a workspace without the key.
              </Note>
            </View>
          </If>
          <If when={!onKey() && !!workspace() && !running()}>
            <View class="px-4 py-3">
              <Note>Start the workspace to sign in to Claude Code here.</Note>
            </View>
          </If>
          <If when={!onKey() && running() && !reachesClaude(workspace())}>
            <View class="px-4 py-3">
              <Note>This workspace can't reach Claude's sign-in. New workspaces reach both; sign in from New workspace.</Note>
            </View>
          </If>
          <If when={!onKey() && running() && reachesClaude(workspace())}>
            <Each of={PROGRAMS}>
              {(p) => (
                <ListRow
                  testID={`terminal-${p().program}`}
                  row={{ title: p().title, subtitle: p().detail }}
                  fields={["title", "subtitle"]}
                  onPress={() => go({ name: "terminal", id: props.id, program: p().program })}
                />
              )}
            </Each>
          </If>
        </ListGroup>

        <ListGroup
          label="Codex, oh-my-pi and Teumi"
          testID="workspace-agents"
          footer={<Meta class="px-4">Each signs in with your ChatGPT account, here only; the sign-in stays with this workspace while it sleeps.</Meta>}
        >
          <If when={!!workspace() && !running()}>
            <View class="px-4 py-3">
              <Note>Start the workspace to sign in to these agents here.</Note>
            </View>
          </If>
          <If when={running() && !reachesOpenAI(workspace())}>
            <View class="px-4 py-3">
              <Note>This workspace can't reach ChatGPT's sign-in. New workspaces reach both; sign in from New workspace.</Note>
            </View>
          </If>
          <If when={running() && reachesOpenAI(workspace())}>
            <Each of={AGENT_SIGN_INS} key={(p) => p.program}>
              {(p) => (
                <ListRow
                  testID={`terminal-${p().program}`}
                  row={{ title: p().title, subtitle: p().detail }}
                  fields={["title", "subtitle"]}
                  onPress={() => go({ name: "terminal", id: props.id, program: p().program })}
                />
              )}
            </Each>
          </If>
        </ListGroup>

        <If when={running()}>
          <View testID="workspace-new-task" class="gap-2 px-4">
            <SectionLabel>New task here</SectionLabel>
            <AgentPicker testID="task-agent" picked={pickedAgent()} onPick={(id) => taskAgent.set(id)} />
            <Input
              testID="task-prompt"
              multiline
              value={taskPrompt()}
              onChange={(e) => taskPrompt.set(e.value)}
              placeholder={`What should ${agentLabel(pickedAgent())} do?`}
              accessibilityLabel="Task"
              class="min-h-20 rounded-md border border-border bg-raised px-3 py-2 text-body text-foreground placeholder:text-muted-foreground focus:border-border-strong max-wide:text-input"
            />
            <If when={taskMessage()}>
              <Text testID="task-message" class="text-body text-destructive">
                {taskMessage()}
              </Text>
            </If>
            <Meta>Runs in /workspace on the sign-in made here (or a model key bound to the workspace).</Meta>
            <ButtonRow>
              <Button testID="task-start" variant="primary" size="sm" label="Start task" busy={taskBusy()} disabled={taskBusy()} onPress={() => void newTask()} />
            </ButtonRow>
          </View>
        </If>

        <If when={!!workspace()?.launch_thread_id}>
          <ListGroup label="Task" testID="workspace-task">
            <ListRow
              testID="workspace-open-task"
              row={{ title: "Open the task", subtitle: "Its session: transcript and approvals" }}
              fields={["title", "subtitle"]}
              onPress={() => go({ name: "thread", id: workspace()!.launch_thread_id! })}
            />
            <Each of={links()} key={(l) => l.url}>
              {(l) => (
                <ListRow
                  testID={`workspace-pr-${l().number ?? l().url}`}
                  row={{ title: l().repo && l().number ? `${l().repo} #${l().number}` : l().url, subtitle: "Draft pull request · opens on GitHub" }}
                  fields={["title", "subtitle"]}
                  onPress={() => void openUrl(l().url).catch(() => {})}
                />
              )}
            </Each>
          </ListGroup>
        </If>

        <If when={(workspace()?.repos ?? []).length > 0}>
          <ListGroup label="Repos" testID="workspace-repos">
            <Each of={workspace()?.repos ?? []} key={(r) => r.repo}>
              {(r) => (
                <View class="ml-4 min-h-11 gap-0.5 border-t border-border py-2 pr-4 first:border-t-0">
                  <Text class="font-mono text-row text-foreground">{r().repo}</Text>
                  <Text class="text-meta text-muted-foreground">
                    {[r().branch ? `from ${r().branch}` : "from the default branch", r().issue ? `issue #${r().issue}` : "", r().work_branch ? `works on ${r().work_branch}` : ""]
                      .filter(Boolean)
                      .join(" · ")}
                  </Text>
                </View>
              )}
            </Each>
          </ListGroup>
        </If>

        <ListGroup label="About" testID="workspace-about">
          <Fact label="State" value={presence().label} />
          <Fact label="Size" value={workspace()?.instance ?? "—"} />
          <Fact testID="workspace-login-from" label="Sign-in from" value={nameOf(workspace()?.login_from) || "None"} />
          <If when={onKey()}>
            <Fact testID="workspace-models" label="Claude models" value="On your Claude API key" />
          </If>
          <Fact label="Allowed hosts" value={(workspace()?.egress ?? []).join(", ") || "None"} />
          <Fact label="Image" value={workspace()?.image_tag ?? "Default"} />
          <Fact label="Made" value={created() || "—"} />
        </ListGroup>

        <If when={isAdmin() && !!workspace()}>
          <View class="items-start px-4">
            <Button testID="workspace-archive" variant="ghost" size="sm" label="Archive workspace" onPress={() => archiving.set(true)} />
          </View>
        </If>
      </PaneBody>
      <Dialog open={archiving()} onClose={() => archiving.set(false)} title={`Archive ${workspace()?.name ?? "this workspace"}?`} testID="archive-dialog">
        <Text class="text-body text-muted-foreground">
          Its sandbox stops now and the workspace leaves the list. Its Claude sign-in goes with it, and workspaces that copy it can no longer start.
        </Text>
        <ButtonRow class="justify-end">
          <Button testID="archive-cancel" label="Cancel" onPress={() => archiving.set(false)} />
          <Button testID="archive-confirm" variant="destructive" label="Archive" disabled={busy()} onPress={() => void archive()} />
        </ButtonRow>
      </Dialog>
    </View>
  );
}
