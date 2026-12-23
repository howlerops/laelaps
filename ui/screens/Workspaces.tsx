// Cloud workspaces (standard §7 Workspaces, M7-012a; client-api.md §5.18): the list, New workspace
// and a workspace's page. Enough for the owner to start cloud work and sign in to Claude Code from
// the phone; the checkpoint timeline, files, preview and a full terminal are M7-012.
//
//   Workspaces:      each workspace with its run state and repos; "New workspace" for admins.
//   New workspace:   a name, one or more repos (picked from the repos the person's connected GitHub
//                    accounts reach, M6-001c, or typed as owner/name; a branch from the repo's list or
//                    typed; an optional issue), the connected accounts with "Connect GitHub", "Use
//                    another account", "Install on another account or org" and, where the app covers
//                    only some of an account's repos, "Add repos on GitHub"; an optional
//                    task prompt, "Use my Claude sign-in from" (`login_from`) and the agent (M4-009a:
//                    Claude Code, oh-my-pi, Codex or Teumi; Claude Code with a sign-in, else the
//                    hub's default). Repos bring the GitHub App (`github: "github_app"`); egress
//                    follows the agent (`@claude-code` or `@openai`; Claude Code's hosts until one is
//                    picked). A 429 is the account's queue: the workspace's page says its place.
//   A workspace:     its state, the task and its pull requests, the Claude Code programs of its
//                    terminal (sign in, save the sign-in for tasks, status), the other agents'
//                    ChatGPT sign-ins (M4-009a: Codex, oh-my-pi, Teumi) and a new task here with any
//                    of them, its repos, Start for a queued or stopped one, and Archive behind a
//                    confirm dialog.
//
// The hub enforces every rule (admins create, start and archive; only a workspace's owner opens
// its terminal or copies its sign-in); the screens show its refusals in its own words.

import { cleanup, openUrl, signal, Storage, Text, untracked, View } from "nsh";
import { Input } from "nsh/base";
import { Button, ButtonRow, Dialog, Field, ListGroup, ListRow, Meta, Note, PaneBody, PaneHeader, SectionLabel, StatusDot } from "../components";
import { githubFailure, githubHere, githubNote, githubOffNote, signInOptions, startGithub } from "../github";
import {
  AGENT_SIGN_INS,
  type AgentId,
  agentLabel,
  AGENTS,
  ApiError,
  archiveWorkspace,
  createWorkspace,
  defaultAgent,
  defaultLoginFrom,
  getWorkspace,
  hub,
  listWorkspaces,
  reachesOpenAI,
  session,
  startedNote,
  startTask,
  startWorkspace,
  type TerminalProgram,
  type ThreadLink,
  threadLinks,
  type Workspace,
  workspaceBody,
  workspaceFailure,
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
import { age, workspacePresence } from "../status";
import { go, workspaceNote } from "../store";

const POLL_MS = 5000;
/** The workspace whose sign-in this device last copied, offered first next time. */
const LAST_LOGIN_KEY = "laelaps.workspaces.login_from";
/** The name of the workspace the first-run note makes: the one sign-in home (M4-009c). */
const HOME_NAME = "home";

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

export function NewWorkspace() {
  const name = signal("");
  const rows = signal<RepoRow[]>([makeRow()]);
  const prompt = signal("");
  const loginFrom = signal("");
  /** The agent picked, or "" until one is: then the default for the sign-in shows as chosen. */
  const agent = signal<AgentId | "">("");
  const sources = signal<Workspace[]>([]);
  /** The list has come back: until then the first-run note stays hidden. */
  const loaded = signal(false);
  const message = signal("");
  const busy = signal(false);
  /** The repos the person's connected GitHub accounts reach (M6-001c), and why not when not. */
  const github = signal<RepoList | null>(null);
  const githubError = signal("");
  /** Whether "Connect GitHub" works here (the hub's own page, with GitHub on), else why not. */
  const linkReady = signal(false);
  const linkOff = signal("");
  const linkNote = signal("");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const repoList = () => github()?.repos ?? [];
  const accounts = () => github()?.accounts ?? [];
  void listGithubRepos().then(
    (list) => {
      if (alive) github.set(list);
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
  /** Connects a GitHub account (GitHub's account picker when one is connected already); the
   * return comes back here. */
  const connect = () => {
    githubNote.set("");
    linkNote.set("");
    void startGithub(hub() ?? "", true, { selectAccount: accounts().length > 0, back: "new-workspace" }).catch((error) => {
      if (alive) linkNote.set(githubFailure(error));
    });
  };
  const open = (url: string | null | undefined) => {
    if (url) void openUrl(url).catch(() => {});
  };
  /** Loads the branches of the repo a row names, once per repo; the default goes in an empty
   * branch field. */
  const loadBranches = (row: RepoRow, repo: GithubRepo) => {
    if (row.branchesFor() === repo.repo) return;
    row.branchesFor.set(repo.repo);
    row.branches.set(null);
    if (!row.branch() && repo.default_branch) row.branch.set(repo.default_branch);
    void listBranches(repo.repo).then(
      (list) => {
        if (!alive || row.branchesFor() !== repo.repo) return;
        row.branches.set(list);
        if (!row.branch() && list.default_branch) row.branch.set(list.default_branch);
      },
      () => {},
    );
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
  void (async () => {
    try {
      const [list, last] = await Promise.all([listWorkspaces(), Storage.getItem(LAST_LOGIN_KEY)]);
      if (!alive) return;
      known.set(list);
      sources.set(list);
      loginFrom.set(defaultLoginFrom(list, last));
      loaded.set(true);
    } catch (error) {
      if (alive) message.set(failure(error));
    }
  })();
  const removeRow = (key: number) => {
    const left = rows().filter((r) => r.key !== key);
    rows.set(left.length > 0 ? left : [makeRow()]);
  };
  const submit = async () => {
    if (busy()) return;
    const built = workspaceBody({
      name: name(),
      repos: rows().map((r) => ({ repo: r.repo(), branch: r.branch(), issue: r.issue() })),
      prompt: prompt(),
      loginFrom: loginFrom(),
      agent: agent(),
    });
    if ("error" in built) {
      message.set(built.error);
      return;
    }
    message.set("");
    busy.set(true);
    try {
      const result = await createWorkspace(built.body);
      if (built.body.login_from) await Storage.setItem(LAST_LOGIN_KEY, built.body.login_from);
      const id = result.workspace?.workspace_id;
      if (id) {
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
  // First run: no workspace yet, so no sign-in to copy. Make the sign-in home first (no repos,
  // no agent: it reaches both Claude's and OpenAI's hosts) and open it, where "Sign in to Claude"
  // is the first thing on the page.
  const makeHome = async () => {
    if (busy()) return;
    const built = workspaceBody({ name: HOME_NAME, repos: [], prompt: "", loginFrom: "", agent: "" });
    if ("error" in built) return;
    message.set("");
    busy.set(true);
    try {
      const result = await createWorkspace(built.body);
      const id = result.workspace?.workspace_id;
      if (id) {
        workspaceNote.set({ id, text: "Your sign-in home is starting. Sign in to Claude here, then Save sign-in for tasks." });
        go({ name: "workspace", id });
        return;
      }
      message.set(startedNote(result));
    } catch (error) {
      if (alive) message.set(failure(error));
    }
    if (alive) busy.set(false);
  };
  const choice = (id: string, label: string, testID: string) => (
    <Button testID={testID} size="sm" label={label} variant={loginFrom() === id ? "primary" : "secondary"} selected={loginFrom() === id} onPress={() => loginFrom.set(id)} />
  );
  return (
    <View testID="new-workspace-page" class="flex-1">
      <PaneHeader title="New workspace" subtitle="A cloud sandbox from your repos, with a task if you like" onBack={() => go({ name: "workspaces" })} />
      <PaneBody measure="form">
        <Field testID="workspace-name" label="Name" value={name()} onChange={(v) => name.set(v)} placeholder="pricing-page" />

        <View class="gap-3">
          <SectionLabel>Repos</SectionLabel>
          <View testID="github-accounts" class="gap-2">
            <If when={githubNote()}>
              <Text testID="github-note" class="text-meta text-foreground">
                {githubNote()}
              </Text>
            </If>
            <If when={accounts().length > 0}>
              <View class="flex-row flex-wrap items-center gap-2">
                <Text class="text-meta text-muted-foreground">GitHub</Text>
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
                <Button testID="github-connect" size="sm" label={accounts().length > 0 ? "Use another account" : "Connect GitHub"} onPress={connect} />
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
          <Each of={rows()} key={(r) => r.key}>
            {(r) => {
              // Test ids by place (repo-1, repo-2, …), the same in every run.
              const at = () => rows().indexOf(r()) + 1;
              const picked = () => findRepo(repoList(), r().repo());
              const suggestions = () => (picked() ? [] : filterRepos(repoList(), r().repo(), SUGGESTIONS));
              // The branch list, filtered by a typed branch that is not one of them yet.
              const branches = () => {
                const list = picked() && r().branchesFor() === picked()!.repo ? r().branches() : null;
                return branchChoices(list, list?.branches.includes(r().branch()) ? "" : r().branch(), BRANCH_CHOICES);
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
            onChange={(e) => prompt.set(e.value)}
            placeholder="What should Claude Code do?"
            accessibilityLabel="Task"
            class="min-h-24 rounded-md border border-border bg-raised px-3 py-2 text-body text-foreground placeholder:text-muted-foreground focus:border-border-strong max-wide:text-input"
          />
        </View>

        <If when={loaded() && sources().length === 0}>
          <View testID="first-signin" class="gap-2 rounded-lg bg-card p-3">
            <Text class="text-body font-medium text-foreground">Set up your Claude sign-in first</Text>
            <Meta>
              Tasks run on your own Claude plan, with a sign-in you make once in a workspace called {HOME_NAME}. Make it, sign in to Claude there, then come back here.
            </Meta>
            <Button testID="first-signin-make" variant="primary" size="sm" label={`Make ${HOME_NAME}`} class="self-start" busy={busy()} disabled={busy()} onPress={() => void makeHome()} />
          </View>
        </If>

        <View class="gap-2">
          <Text class="text-meta font-medium text-muted-foreground">Use my Claude sign-in from</Text>
          <View testID="login-from" role="radiogroup" accessibilityLabel="Use my Claude sign-in from" class="flex-row flex-wrap gap-2">
            {choice("", "None", "login-from-none")}
            <Each of={sources()} key={(w) => w.workspace_id}>
              {(w) => choice(w().workspace_id, w().name, `login-from-${w().workspace_id}`)}
            </Each>
          </View>
          <Meta>
            {loginFrom()
              ? "The task runs Claude Code on your own Claude plan, with the sign-in you saved in that workspace (Save sign-in for tasks)."
              : "Without a sign-in, a task needs a model key bound to the workspace."}
          </Meta>
        </View>

        <View class="gap-2">
          <Text class="text-meta font-medium text-muted-foreground">Agent</Text>
          <AgentPicker testID="workspace-agent" picked={agent() || defaultAgent(loginFrom())} onPick={(id) => agent.set(id)} />
          <Meta>
            {(agent() || defaultAgent(loginFrom())) === "claude-code"
              ? "Claude Code's hosts are allowed, for its sign-in and its work."
              : loginFrom()
                ? `OpenAI's hosts are allowed. ${agentLabel(agent() || defaultAgent(loginFrom()))} borrows the ChatGPT sign-in from the workspace you picked above.`
                : `OpenAI's hosts are allowed, so you can sign in to ${agentLabel(agent() || defaultAgent(loginFrom()))} with your ChatGPT account on the workspace's page, then start tasks there.`}
          </Meta>
        </View>

        <If when={message()}>
          <Text testID="new-workspace-message" class="text-body text-destructive">
            {message()}
          </Text>
        </If>
        <ButtonRow>
          <Button testID="workspace-create" variant="primary" label="Create workspace" busy={busy()} disabled={busy()} onPress={() => void submit()} />
          <Button testID="workspace-cancel" variant="ghost" label="Cancel" onPress={() => go({ name: "workspaces" })} />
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
  /** The agent a new task here runs when none is picked: Claude Code where its hosts are allowed. */
  const pickedAgent = (): AgentId => taskAgent() || ((workspace()?.egress ?? []).includes("claude.ai") ? "claude-code" : "omp");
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
          <If when={!!workspace() && !running()}>
            <View class="px-4 py-3">
              <Note>Start the workspace to sign in to Claude Code here.</Note>
            </View>
          </If>
          <If when={running()}>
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
              <Note>This workspace cannot reach OpenAI's sign-in. Make one with Codex, oh-my-pi or Teumi as its agent.</Note>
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
