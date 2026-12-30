// Cloud copies (standard §7 Task copies and A copy, M7-012a; client-api.md §5.18): the list, and one
// copy's page. A copy is the hub's workspace: the machine in the cloud one task runs in, or the one
// that keeps your sign-ins (Your computer). New ones are made by New task (NewTask.tsx).
//
//   Task copies:     each with whether it is awake, and its repos.
//   A copy:          its task and pull requests first, then a new task here with any agent, its repos
//                    and facts, and last what is rarely needed: each agent's own sign-in in this copy
//                    alone (M4-009a), and Archive behind a confirm dialog. "Wake" starts a sleeping one.
//
// The hub enforces every rule (admins create, start and archive; only the person who made a workspace
// opens its terminal or copies its sign-in); the screens show its refusals in its own words.

import { cleanup, openUrl, signal, Text, untracked, View } from "nsh";
import { Input } from "nsh/base";
import { Button, ButtonRow, Dialog, ListGroup, ListRow, Meta, Note, PaneBody, PaneHeader, SectionLabel, StatusDot } from "../components";
import {
  AGENT_SIGN_INS,
  type AgentId,
  agentLabel,
  ApiError,
  archiveWorkspace,
  DEFAULT_AGENT,
  getWorkspace,
  listWorkspaces,
  ownWorkspaces,
  reachesClaude,
  reachesOpenAI,
  session,
  startedNote,
  startTask,
  startWorkspace,
  type TerminalProgram,
  type ThreadLink,
  threadLinks,
  type Workspace,
} from "../hub";
import { age, workspacePresence } from "../status";
import { cloud, computer, go, isAdmin, isOrgOwner, machineKnown, personAt, workspaceNote } from "../store";
import { AgentPicker } from "./NewTask";
import { copyName, mayCopy, openBox, openCopy } from "./draft";
import { failure } from "./signins";

const POLL_MS = 5000;
const reposLine = (w: Workspace) => (w.repos ?? []).map((r) => r.repo).join(", ");
const nameOf = (id: string | null | undefined) => (id ? (cloud().find((w) => w.workspace_id === id)?.name ?? id) : "");

/** One label and value, as on a machine's page. */
function Fact(props: { label: string; value: string; testID?: string }) {
  return (
    <View testID={props.testID} class="ml-4 min-h-11 flex-row items-center gap-3 border-t border-border py-2 pr-4 first:border-t-0">
      <Text class="w-28 text-meta text-muted-foreground">{props.label}</Text>
      <Text class="flex-1 text-body text-foreground">{props.value}</Text>
    </View>
  );
}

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
      list.set(ownWorkspaces(next, session()?.user?.id));
      cloud.set(next);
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
        title="Task copies"
        subtitle="Each task runs in a copy of its own"
        onBack={() => go({ name: "computer" })}
        actions={
          <If when={isAdmin()}>
            <Button testID="workspace-new" size="sm" label="New task" onPress={openBox} />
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
              <Note>No copies yet. Your first task makes one.</Note>
            </View>
          </If>
          <Each of={list()} key={(w) => w.workspace_id}>
            {(w) => {
              const presence = () => workspacePresence(w(), machineKnown(w().machine_id ?? ""));
              return (
                <ListRow
                  testID={`workspace-${w().workspace_id}`}
                  row={{
                    title: w().workspace_id === computer()?.id ? "Your computer" : w().name,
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
          <Meta class="px-4">Only admins can start cloud tasks, and wake or archive their copies.</Meta>
        </If>
      </PaneBody>
    </View>
  );
}

// ---- a workspace ------------------------------------------------------------------------------

const PROGRAMS: { program: TerminalProgram; title: string; detail: string }[] = [
  { program: "login", title: "Sign in to Claude", detail: "Claude Code's own sign-in, with your Claude account" },
  { program: "setup-token", title: "Save sign-in for tasks", detail: "A one-year sign-in that tasks copy" },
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
  if (cloud().length === 0) void listWorkspaces().then((list) => cloud.set(list)).catch(() => {});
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
  /** The agent a new task here runs when none is picked: Teumi (M4-009f), which runs on the Claude
   * plan's sign-in, the ChatGPT one or the Claude API key. */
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
  const presence = () => workspacePresence(workspace() ?? undefined, machineKnown(workspace()?.machine_id ?? ""));
  const running = () => workspace()?.run_state === "running";
  /** Whose copy it is, when it isn't yours: its owner alone wakes it, works in it and signs in there. */
  const person = () => personAt(workspace()?.machine_id ?? "");
  /** The defaults its own list doesn't name: one that it does name is allowed in full. */
  const downloads = () => (workspace()?.egress_downloads ?? []).filter((host) => !(workspace()?.egress ?? []).includes(host));
  const created = () => {
    const at = age(workspace()?.created_at);
    return at ? (at === "now" ? "Just now" : `${at} ago`) : "";
  };
  return (
    <View testID={`workspace-page-${props.id}`} class="flex-1">
      <PaneHeader
        title={workspace()?.name ?? (loaded() ? "Not found" : "Loading…")}
        subtitle={[presence().label, workspace()?.instance].filter(Boolean).join(" · ")}
        badge={<StatusDot testID={`workspace-presence-${props.id}`} status={presence().status} label={presence().label} />}
        onBack={() => go({ name: "workspaces" })}
        actions={
          <If when={isAdmin() && !!workspace() && !running() && !person()}>
            <Button testID="workspace-start" size="sm" label="Wake" disabled={busy()} onPress={() => void start()} />
          </If>
        }
      />
      <PaneBody measure="list">
        <If when={note()}>
          <Text testID="workspace-note" class="text-body text-foreground">
            {note()}
          </Text>
        </If>
        <If when={computer()?.id === props.id}>
          <Note class="px-4">This is your computer: it keeps your sign-ins, and new tasks copy them from here.</Note>
        </If>
        <If when={message() || loadError()}>
          <Text testID="workspace-message" class="text-body text-destructive">
            {message() || loadError()}
          </Text>
        </If>

        <If when={!!workspace()?.launch_thread_id}>
          <ListGroup label="Task" testID="workspace-task">
            <ListRow
              testID="workspace-open-task"
              row={{ title: "Open the task", subtitle: "What it did, and what it asks" }}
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

        <If when={running() && !person()}>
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
            <Meta>Runs in this copy, beside what the last task left here.</Meta>
            <ButtonRow>
              <Button testID="task-start" variant="primary" size="sm" label="Start task" busy={taskBusy()} disabled={taskBusy()} onPress={() => void newTask()} />
            </ButtonRow>
          </View>
        </If>

        <If when={mayCopy(workspace())}>
          <ListGroup>
            <ListRow
              testID="workspace-copy"
              row={{ title: computer()?.id === props.id ? "New task with everything on it" : "New task from this copy", subtitle: "Starts with its files and changes" }}
              fields={["title", "subtitle"]}
              onPress={() => openCopy(workspace()!)}
            />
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
          <If when={!!person()}>
            <Fact testID="workspace-person" label="Whose" value={person()} />
          </If>
          <Fact label="Size" value={workspace()?.instance ?? "—"} />
          <Fact testID="workspace-login-from" label="Sign-in from" value={nameOf(workspace()?.login_from) || "None"} />
          <If when={!!workspace()?.fork_from}>
            <Fact testID="workspace-fork-from" label="Copy of" value={copyName(workspace()?.fork_from)} />
          </If>
          <If when={onKey()}>
            <Fact testID="workspace-models" label="Claude models" value="On your Claude API key" />
          </If>
          <Fact testID="workspace-hosts" label="Allowed hosts" value={(workspace()?.egress ?? []).join(", ") || "None"} />
          <If when={downloads().length > 0}>
            <Fact testID="workspace-hosts-default" label="Allowed by default" value={`${downloads().join(", ")} (downloads only)`} />
          </If>
          <Fact label="Image" value={workspace()?.image_tag ?? "Default"} />
          <Fact label="Made" value={created() || "—"} />
        </ListGroup>

        <If when={!person()}>
        <ListGroup
          label="Claude Code"
          testID="workspace-claude"
          footer={<Meta class="px-4">For this copy alone, and only for the person who made it. Your computer's sign-ins are copied in already.</Meta>}
        >
          <If when={onKey()}>
            <View class="px-4 py-3">
              <Note testID="workspace-claude-key">
                This copy runs Claude models on your Claude API key (Teumi and oh-my-pi, billed per use by Anthropic), so Claude Code's sign-in is off here.
              </Note>
            </View>
          </If>
          <If when={!onKey() && !!workspace() && !running()}>
            <View class="px-4 py-3">
              <Note>Wake it to sign in to Claude Code here.</Note>
            </View>
          </If>
          <If when={!onKey() && running() && !reachesClaude(workspace())}>
            <View class="px-4 py-3">
              <Note>This copy can't reach Claude's sign-in. New ones can: sign in from Your computer.</Note>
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
          footer={<Meta class="px-4">Each signs in with your ChatGPT account, for this copy alone.</Meta>}
        >
          <If when={!!workspace() && !running()}>
            <View class="px-4 py-3">
              <Note>Wake it to sign in to these agents here.</Note>
            </View>
          </If>
          <If when={running() && !reachesOpenAI(workspace())}>
            <View class="px-4 py-3">
              <Note>This copy can't reach ChatGPT's sign-in. New ones can: sign in from Your computer.</Note>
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
        </If>

        <If when={isAdmin() && !!workspace() && (!person() || isOrgOwner())}>
          <View class="items-start px-4">
            <Button testID="workspace-archive" variant="ghost" size="sm" label="Archive this copy" onPress={() => archiving.set(true)} />
          </View>
        </If>
      </PaneBody>
      <Dialog open={archiving()} onClose={() => archiving.set(false)} title={`Archive ${workspace()?.name ?? "this copy"}?`} testID="archive-dialog">
        <Text testID="archive-text" class="text-body text-muted-foreground">
          {person()
            ? `This is ${person()}'s copy. It stops now and leaves the list. Their files, backups and the sign-ins saved in it are deleted for good. Its task stays readable, and its pull requests stay on GitHub.`
            : "It stops now and leaves the list. Its files, its backups and the sign-ins saved in it are deleted for good. Its task stays readable, and its pull requests stay on GitHub."}
        </Text>
        <ButtonRow class="justify-end">
          <Button testID="archive-cancel" label="Cancel" onPress={() => archiving.set(false)} />
          <Button testID="archive-confirm" variant="destructive" label="Archive" disabled={busy()} onPress={() => void archive()} />
        </ButtonRow>
      </Dialog>
    </View>
  );
}
