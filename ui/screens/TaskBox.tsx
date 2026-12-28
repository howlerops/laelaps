// The home's task box (standard §7 Home, M7-019): the small view of the form New task shows in full. It
// takes the words, photos and files, shows the repo and the agent they go to, and its Start starts the
// task and opens its page. New task comes only when it is asked for, or when something is missing that
// the box has no room to ask: a repo never chosen here, or a sign-in.

import { effect, platform, signal, Text, View } from "nsh";
import { Input, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { Button, Icon, IconButton, Meta, StatusDot } from "../components";
import { bindKey, keyLabel } from "../config/ui";
import { type AgentId, agentLabel, AGENTS, agentSignins, ownWorkspaces, session, takesClaudeKey, usesClaudeKey, workspaceBody } from "../hub";
import { type GithubRepo, listGithubRepos } from "../repos";
import { cloud, computer, go, knownComputer } from "../store";
import { draft, draftProblem, formOf, launchError, launching, makeRow, misplacedCommand, nameFrom, openForm } from "./draft";
import { AttachButtons, FileChips } from "./Files";
import { failure, KIND_NAME } from "./signins";
import { launch, StartProblem } from "./Starting";

/** Repos the box offers; every other one is a press away on New task. */
const REPOS = 6;

/** The repos the person's GitHub accounts reach, read once for whoever is signed in. */
const reach = signal<GithubRepo[]>([]);
let reachOf = "";
function readReach(): void {
  const me = session()?.token ?? "";
  if (!me || me === reachOf) return;
  reachOf = me;
  reach.set([]);
  void listGithubRepos().then(
    (list) => void (me === reachOf && reach.set(list.repos)),
    () => {
      // New task says why; the box still offers the repos used before.
      if (me === reachOf) reachOf = "";
    },
  );
}

const repoOf = () => draft.rows()[0]?.repo().trim() ?? "";
const onKey = () => usesClaudeKey({ agent: draft.agent(), claudeKey: draft.claudeKey() });
/** The repos to offer: the one picked, those the person's tasks used, then the rest they reach. */
const repos = () => {
  const used = ownWorkspaces(cloud(), session()?.user?.id).flatMap((w) => (w.repos ?? []).map((r) => r.repo));
  return [...new Set([repoOf(), ...used, ...reach().map((r) => r.repo)].filter(Boolean))].slice(0, REPOS);
};
function pickRepo(repo: string): void {
  draft.noRepo.set(!repo);
  if (repo && repo === repoOf()) return;
  const row = makeRow();
  row.repo.set(repo);
  row.branch.set(reach().find((r) => r.repo === repo)?.default_branch ?? "");
  draft.rows.set([row]);
}
/** The repo in few words: its name, the branch when it is not the default one, and how many more. */
function repoWords(): string {
  const repo = repoOf();
  if (!repo) return draft.noRepo() ? "No repo" : "Choose a repo";
  const branch = draft.rows()[0]!.branch().trim();
  const usual = reach().find((r) => r.repo === repo)?.default_branch;
  const other = branch && (usual ? branch !== usual : !["main", "master"].includes(branch));
  const more = draft.rows().filter((r) => r.repo().trim()).length - 1;
  return `${repo.split("/").at(-1)}${other ? ` · ${branch}` : ""}${more > 0 ? ` +${more}` : ""}`;
}
const agentWords = (agent: AgentId) => `${agentLabel(agent)}${draft.claudeKey() && takesClaudeKey(agent) ? " · API key" : ""}`;
/** The agent has no sign-in to run on, as far as is known. */
const signedOut = () => {
  const held = computer()?.signins;
  return !onKey() && !draft.loginFrom() && !!held && !agentSignins(draft.agent()).some((kind) => held[kind]);
};

/** Starts the form's task as the box shows it, or opens New task when that has to ask first. */
function start(note: (text: string) => void): void {
  if (launching()) return;
  launchError.set("");
  if (!draft.prompt().trim() && draft.files.list().length === 0) return note("Write what you want done.");
  const problem = draftProblem();
  if (problem) return note(problem);
  if (signedOut()) return openForm();
  if (!repoOf() && !draft.noRepo()) {
    launchError.set("Choose a repo first, or press Start to go without one.");
    return openForm();
  }
  const form = { ...formOf(), name: draft.name().trim() || nameFrom(draft.prompt()) };
  void launch(async (on) => {
    let from = "";
    if (!onKey()) {
      from = ownWorkspaces(cloud(), session()?.user?.id).find((w) => w.workspace_id === form.loginFrom)?.workspace_id ?? "";
      if (!from) {
        if (!computer()) on("signin");
        const mine = await knownComputer();
        if (!mine) throw new StartProblem("Couldn't check your sign-ins. Press Start to try again.");
        if (signedOut()) throw new StartProblem(`${agentLabel(form.agent)} needs your ${agentSignins(draft.agent()).map((kind) => KIND_NAME[kind]).join(" or ")} sign-in first.`);
        from = mine.id;
      }
    }
    const built = workspaceBody({ ...form, loginFrom: from });
    if ("error" in built) throw new StartProblem(built.error);
    return built.body;
  }, failure);
}

export function TaskBox(props: { placeholder: string; roomy?: boolean }) {
  const { prompt, files } = draft;
  const note = signal("");
  readReach();
  const send = () => start((text) => note.set(text));
  effect(() => bindKey("session.send", () => (prompt().trim() ? send() : undefined), { when: "always" }));
  const chip = "h-8 flex-row items-center gap-1.5 rounded-sm bg-accent px-2.5 hover:opacity-80";
  const popup = "min-w-52 max-w-80 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]";
  const item = "h-9 max-wide:h-11 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent";
  const chips = () => (
    <>
      <Menu
        placement="bottom"
        align="start"
        offset={6}
        popupClass={popup}
        backdropClass="bg-scrim"
        trigger={
          <View testID="task-options" accessibilityLabel={`Repo: ${repoOf() || (draft.noRepo() ? "none" : "none chosen")}. Change`} class={`shrink ${chip}`}>
            <Text class={`shrink text-row text-foreground truncate ${repoOf() ? "font-mono" : ""}`}>{repoWords()}</Text>
            <Icon name="chevron-down" tone="muted-foreground" class="size-3" />
          </View>
        }
      >
        <Each of={repos()} key={(r) => r}>
          {(r) => (
            <MenuItem testID={`task-repo-${r().replace("/", "-")}`} class={item} onSelect={() => pickRepo(r())}>
              <Text class={`font-mono text-row truncate ${r() === repoOf() ? "text-popover-foreground" : "text-muted-foreground"}`}>{r()}</Text>
            </MenuItem>
          )}
        </Each>
        <If when={repos().length > 0}>
          <MenuSeparator class="-mx-1 my-1 h-px bg-border" />
        </If>
        <MenuItem testID="task-repo-none" class={item} onSelect={() => pickRepo("")}>
          <Text>No repo</Text>
        </MenuItem>
        <MenuItem testID="task-repo-other" class={item} onSelect={openForm}>
          <Text>Another repo or branch…</Text>
        </MenuItem>
      </Menu>
      <Menu
        placement="bottom"
        align="start"
        offset={6}
        popupClass={popup}
        backdropClass="bg-scrim"
        trigger={
          <View testID="task-agent-chip" accessibilityLabel={`Agent: ${agentWords(draft.agent())}. Change`} class={`shrink-0 ${chip}`}>
            <Text class="text-row text-foreground">{agentWords(draft.agent())}</Text>
            <Icon name="chevron-down" tone="muted-foreground" class="size-3" />
          </View>
        }
      >
        <Each of={AGENTS} key={(a) => a.id}>
          {(a) => (
            <MenuItem testID={`task-agent-pick-${a().id}`} class={item} onSelect={() => draft.agent.set(a().id)}>
              <Text class={a().id === draft.agent() ? "text-popover-foreground" : "text-muted-foreground"}>{agentWords(a().id)}</Text>
            </MenuItem>
          )}
        </Each>
      </Menu>
    </>
  );
  const attach = () => <AttachButtons id="task-" of={files} onNote={(text) => note.set(text)} />;
  const startButton = () => (
    <>
      <If when={platform.desktop}>
        <Text class="font-mono text-label text-muted-foreground">{keyLabel("session.send")}</Text>
      </If>
      <Button testID="home-start" variant="primary" size="sm" label="Start" onPress={send} />
    </>
  );
  /** One line under the box: what stopped the last start, else what the next one needs to say. */
  const problem = () => note() || launchError();
  const hint = () => {
    if (misplacedCommand(prompt())) return `Commands like /${misplacedCommand(prompt())} only run when the task starts with them.`;
    if (signedOut()) return `${agentLabel(draft.agent())} needs your ${agentSignins(draft.agent()).map((kind) => KIND_NAME[kind]).join(" or ")} sign-in. Start asks for it.`;
    return onKey() ? "Billed per use to your Claude API key." : "";
  };
  return (
    <View class="gap-2">
      <If when={launching()}>
        <View testID="task-starting" class="flex-row items-center gap-3 rounded-md bg-raised p-3.5">
          <StatusDot status="working" label="Starting" />
          <Text class="flex-1 text-body text-foreground truncate max-wide:text-input">{`Starting ${launching()?.title ?? ""}`}</Text>
          <Button testID="task-starting-open" size="sm" label="Open" onPress={() => go({ name: "starting" })} />
        </View>
      </If>
      <If when={!launching()}>
        <View testID="task-box" class="gap-2 rounded-md bg-raised p-3.5">
          <View class="flex-row">
            <Text class="w-6 pt-px font-mono text-body leading-[1.5] text-attention">❯</Text>
            <Input
              testID="home-prompt"
              multiline
              value={prompt()}
              onChange={(e: { value: string }) => {
                prompt.set(e.value);
                note.set("");
                launchError.set("");
              }}
              placeholder={props.placeholder}
              accessibilityLabel="What should we work on?"
              class={`max-h-40 flex-1 text-body leading-[1.5] text-foreground placeholder:text-muted-foreground max-wide:text-input ${props.roomy ? "min-h-16" : "min-h-6"}`}
            />
            <IconButton testID="task-full" icon="expand" label="Open the full form" large={!props.roomy} onPress={openForm} class={props.roomy ? "-mr-1.5 -mt-1" : "-mb-3 -mr-2.5 -mt-2.5"} />
          </View>
          <FileChips of={files} />
          <If when={props.roomy}>
            <View class="flex-row items-center gap-2">
              {chips()}
              <View class="flex-1" />
              {attach()}
              {startButton()}
            </View>
          </If>
          <If when={!props.roomy}>
            <View class="flex-row items-center gap-2 pt-1">{chips()}</View>
            <View class="-mb-1.5 -ml-2.5 flex-row items-center gap-1">
              {attach()}
              <View class="flex-1" />
              {startButton()}
            </View>
          </If>
        </View>
        <If when={problem()}>
          <Text testID="task-problem" class="px-1 text-meta text-destructive">
            {problem()}
          </Text>
        </If>
        <If when={!problem() && hint()}>
          <Meta testID="task-hint" class="px-1">
            {hint()}
          </Meta>
        </If>
      </If>
    </View>
  );
}
