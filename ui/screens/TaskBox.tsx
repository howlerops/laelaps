// The home's task box (standard §7 Home, M7-019): the small view of the form New task shows in full. It
// takes the words, photos and files, shows the repo and the agent they go to, and its Start starts the
// task and opens its page. What is missing, a repo or a sign-in, is asked on that page (Starting.tsx), and
// the same task goes on from there. New task comes only when it is asked for.

import { cleanup, effect, platform, signal, Text, untracked, View } from "nsh";
import { Input, Menu, MenuItem, MenuSeparator } from "nsh/base";
import { Button, Icon, IconButton, Meta, StatusDot } from "../components";
import { bindKey, focused, sends } from "../config/ui";
import { type AgentId, agentLabel, AGENTS, agentSignins, ownWorkspaces, session, takesClaudeKey, usesClaudeKey, workspaceBody } from "../hub";
import { type GithubRepo, listGithubRepos } from "../repos";
import { cloud, computer, go, knownComputer } from "../store";
import { boxWanted, draft, draftProblem, formOf, freeName, lastTask, launchError, launching, makeRow, misplacedCommand, nameFrom, openForm } from "./draft";
import { earlyStart, usedRepo } from "./early";
import { AttachButtons, FileChips } from "./Files";
import { failure, KIND_NAME } from "./signins";
import { launch, StartProblem } from "./Starting";

/** Repos the box offers; every other one is a press away on New task. */
const REPOS = 6;

/** The repos the person's GitHub accounts reach, read once for whoever is signed in. */
const reach = signal<GithubRepo[]>([]);
/** The organizations Laelaps can make a repo in for them (APP-006). */
export const makesIn = signal<string[]>([]);
let reachOf = "";
export function readReach(): void {
  const me = session()?.token ?? "";
  if (!me || me === reachOf) return;
  reachOf = me;
  reach.set([]);
  makesIn.set([]);
  void listGithubRepos().then(
    (list) => {
      if (me !== reachOf) return;
      reach.set(list.repos);
      makesIn.set(list.installations.filter((i) => i.can_create).map((i) => i.owner));
    },
    () => {
      // New task says why; the box still offers the repos used before.
      if (me === reachOf) reachOf = "";
    },
  );
}

const repoOf = () => draft.rows()[0]?.repo().trim() ?? "";
const onKey = () => usesClaudeKey({ agent: draft.agent(), claudeKey: draft.claudeKey() });
/** The repos to offer: the one picked, those the person's tasks used, then the rest they reach. */
export const repos = () => {
  const used = ownWorkspaces(cloud(), session()?.user?.id).flatMap((w) => (w.repos ?? []).map((r) => r.repo));
  return [...new Set([repoOf(), ...used, ...reach().map((r) => r.repo)].filter(Boolean))].slice(0, REPOS);
};
export function pickRepo(repo: string): void {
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
export const signedOut = () => {
  const held = computer()?.signins;
  return !onKey() && !draft.loginFrom() && !!held && !agentSignins(draft.agent()).some((kind) => held[kind]);
};

/** The workspace whose sign-ins Start copies, as far as is known now: "" on the key, null for none. */
const signinFrom = () => {
  if (onKey()) return "";
  if (!computer() || signedOut()) return null;
  const picked = draft.loginFrom();
  return ownWorkspaces(cloud(), session()?.user?.id).find((w) => w.workspace_id === picked)?.workspace_id ?? (computer()!.id || null);
};
/** Every repo the box shows was picked, never half typed; New task's own may be. */
const knownRepo = (repo: string) => usedRepo(repo) || lastTask().repo === repo || reach().some((r) => r.repo === repo);

/** On a device that started no task yet, the repo of the person's newest one, else the only one there is:
 * the box shows it, so it is there to change before anything starts. */
function usualRepo(): void {
  if (repoOf() || draft.noRepo() || lastTask().repo || lastTask().noRepo) return;
  const used = ownWorkspaces(cloud(), session()?.user?.id)
    .filter((w) => (w.repos ?? []).length > 0)
    .sort((a, b) => (b.created_at ?? "").localeCompare(a.created_at ?? ""))[0]?.repos?.[0]?.repo;
  const repo = used ?? (reach().length === 1 ? reach()[0]!.repo : "");
  if (repo) pickRepo(repo);
}

/** Starts the form's task as the box shows it: its page opens at once, and asks there for what is missing. */
export function startTask(note: (text: string) => void): void {
  if (launching()) return;
  launchError.set("");
  if (!draft.prompt().trim() && draft.files.list().length === 0) return note("Write what you want done.");
  const problem = draftProblem();
  if (problem) return note(problem);
  void launch(async (on, ask) => {
    if (!repoOf() && !draft.noRepo()) await ask("repo");
    /** The workspace a sign-in was made in just now, on the task's page. */
    let made = "";
    const signin = async () => {
      await ask("signin");
      made = draft.loginFrom();
    };
    if (signedOut()) await signin();
    // A name of its own: a second task from the same words is refused by the hub otherwise.
    const form = { ...formOf(), name: draft.name().trim() || freeName(nameFrom(draft.prompt()), cloud()) };
    let from = "";
    if (!onKey()) {
      from = made || (ownWorkspaces(cloud(), session()?.user?.id).find((w) => w.workspace_id === form.loginFrom)?.workspace_id ?? "");
      if (!from) {
        if (!computer()) on("signin");
        const mine = await knownComputer();
        if (!mine) throw new StartProblem("Couldn't check your sign-ins. Press Start to try again.");
        // Known only now: asked for on the task's page, like the rest.
        if (signedOut()) await signin();
        from = made || (computer()?.id ?? mine.id);
      }
    }
    const built = workspaceBody({ ...form, loginFrom: from });
    if ("error" in built) throw new StartProblem(built.error);
    return built.body;
  }, failure, "home");
}

export function TaskBox(props: { placeholder: string; roomy?: boolean; /** Sends what another box on the screen holds, if that one has the focus. */ other?: () => boolean }) {
  const { prompt, files } = draft;
  const note = signal("");
  // A start that was left while it asked something is over: its words are in the box again.
  if (untracked(launching)?.asks) launching.set(null);
  readReach();
  effect(() => {
    cloud();
    reach();
    untracked(usualRepo);
  });
  let box: { focus?: () => void } | null = null;
  // New task was pressed, here or on another page: once the box is there, it has the keyboard.
  effect(() => {
    if (!boxWanted()) return;
    const soon = setTimeout(() => {
      boxWanted.set(false);
      box?.focus?.();
    }, 0);
    cleanup(() => clearTimeout(soon));
  });
  const typing = earlyStart(signinFrom, knownRepo);
  const send = () => startTask((text) => note.set(text));
  effect(() => bindKey("session.send", () => (props.other?.() || !prompt().trim() ? undefined : send()), { when: "always" }));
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
      {/* Focused leaves the agent to the full form, one press away. */}
      <If when={!focused()}>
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
      </If>
    </>
  );
  const attach = () => <AttachButtons id="task-" of={files} onNote={(text) => note.set(text)} />;
  const startButton = () => (
    <>
      <If when={platform.desktop}>
        <Text class="font-mono text-label text-muted-foreground">↩</Text>
      </If>
      <Button testID="home-start" variant="primary" size="sm" label="Start" onPress={send} />
    </>
  );
  /** One line under the box: what stopped the last start, else what the next one needs to say. */
  const problem = () => note() || launchError();
  const hint = () => {
    if (misplacedCommand(prompt())) return `Commands like /${misplacedCommand(prompt())} only run when the task starts with them.`;
    if (signedOut()) return `${agentLabel(draft.agent())} needs your ${agentSignins(draft.agent()).map((kind) => KIND_NAME[kind]).join(" or ")} sign-in. You're asked for it when you start.`;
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
              ref={(r: unknown) => (box = r as typeof box)}
              multiline
              {...sends(send)}
              value={prompt()}
              onChange={(e: { value: string }) => {
                prompt.set(e.value);
                typing();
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
