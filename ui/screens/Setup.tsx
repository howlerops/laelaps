// The first visit and Your computer (standard §7). Your computer is the cloud workspace that keeps your
// sign-ins: made by the first of them, asleep when nothing uses it. The first visit asks for one thing at
// a time, with the gold frame on the step that waits; Your computer is the same sign-ins to look after
// later, the copies your tasks run in, and your own computers as an extra.

import type { JSX } from "nsh";
import { safeArea, Scroll, Text, View } from "nsh";
import { AppMark, Button, Display, IconButton, isWide, ListGroup, ListRow, MarkStrip, Meta, Note, PaneBody, PaneHeader, SectionLabel, StatusDot } from "../components";
import { ownWorkspaces, session, type Workspace } from "../hub";
import { machinePresence, workspacePresence } from "../status";
import { cloud, computer, computerUnread, go, isAdmin, loadComputer, machineName, machineKnown, ownComputers, skipSetup, threads } from "../store";
import { IdeasLink } from "./Ideas";
import { mayCopy, openCopy } from "./draft";
import { GithubActions, SigninButton, SigninNotes, SigninRows, type SigninState, useSignins } from "./signins";

/** One step of the first visit: done, the one that waits (in the gold frame, with its action), or later. */
function Step(props: { testID: string; state: SigninState; now: boolean; title: string; detail: string; children?: JSX.Element }) {
  const mark = () =>
    props.state === "on" ? (
      <StatusDot status="done" label="Done" />
    ) : props.now ? (
      <Text class="w-4 text-center font-mono text-body font-medium text-attention">❯</Text>
    ) : (
      <StatusDot status="offline" label="Not yet" />
    );
  return (
    <View testID={props.testID} class={`flex-row gap-3 rounded-md p-4 ${props.now ? "border-2 border-attention" : "border-2 border-background"}`}>
      <View class="h-6 w-4 items-center justify-center">{() => mark()}</View>
      <View class="flex-1 gap-3">
        <View class="gap-0.5">
          <Text class="text-body font-medium leading-[1.5] text-foreground max-wide:text-input">{props.title}</Text>
          <Text class="text-row leading-[1.45] text-muted-foreground">{props.detail}</Text>
        </View>
        <If when={props.now}>{props.children}</If>
      </View>
    </View>
  );
}

export function Setup() {
  const s = useSignins("setup");
  const claude = () => s.stateOf("claude");
  const github = () => s.githubState();
  const chatgpt = () => s.stateOf("chatgpt");
  /** The step that waits: Claude, then GitHub (where it can be connected here), then nothing. */
  const now = () => (claude() === "checking" ? "" : claude() !== "on" && chatgpt() !== "on" ? "claude" : github() === "off" ? "github" : "");
  const ready = () => claude() === "on" || chatgpt() === "on";
  const done = async () => {
    skipSetup();
    await loadComputer();
    go({ name: "home" });
  };
  return (
    <View testID="setup-page" class="flex-1">
      <Scroll class="flex-1">
        <View class="w-full max-w-[480px] gap-5 self-center px-3 pb-6 pt-8">
          <View class="gap-3 px-4">
            <AppMark size="xl" />
            <Display>Set up your computer</Display>
            <Note>Sign in here once. Every task runs in a copy that starts signed in, and nothing gets installed.</Note>
          </View>
          <View class="gap-1">
            <Step testID="setup-claude" state={claude()} now={now() === "claude"} title="Sign in to Claude" detail="Uses the Claude plan you already pay for.">
              <SigninButton of={s} kind="claude" testID="signin-claude-go" size="lg" block />
              <SigninNotes of={s} />
            </Step>
            <Step testID="setup-github" state={github()} now={now() === "github"} title="Connect GitHub" detail="So a task can open your repos and send you pull requests.">
              <GithubActions of={s} />
            </Step>
            <Step testID="setup-chatgpt" state={chatgpt()} now={false} title="Sign in to ChatGPT" detail="Only if you want Codex. You can add it later." />
          </View>
          <If when={now() !== "claude"}>
            <View class="px-4">
              <SigninNotes of={s} />
            </View>
          </If>
          {/* Ideas need none of these sign-ins; a wide window has them in the sidebar. */}
          <If when={!isWide()}>
            <View class="px-4">
              <IdeasLink />
            </View>
          </If>
          <If when={ready()}>
            <View class="px-4">
              <Button testID="setup-done" variant={now() ? "secondary" : "primary"} size="lg" block label="Write your first task" onPress={() => void done()} />
            </View>
          </If>
        </View>
      </Scroll>
      <View class="min-h-11 flex-row items-center gap-3 px-5" style={{ paddingBottom: safeArea().bottom }}>
        <MarkStrip />
        <Text class={`text-row ${now() ? "text-attention" : "text-muted-foreground"}`}>{now() ? "Waiting for you" : ready() ? "Ready" : "Checking…"}</Text>
        <View class="flex-1" />
        {/* The sidebar has it on wide screens; here this page stands in for the home. */}
        <If when={!isWide()}>
          <IconButton testID="settings" icon="settings" label="Settings" large onPress={() => go({ name: "settings" })} />
        </If>
        <If when={!ready()}>
          <Button
            testID="setup-skip"
            variant="ghost"
            size="sm"
            label="Skip for now"
            onPress={() => {
              skipSetup();
              go({ name: "home" });
            }}
          />
        </If>
      </View>
    </View>
  );
}

const stateOf = (w: Workspace | undefined) => workspacePresence(w, machineKnown(w?.machine_id ?? ""));

/** Your computer's state in a line: "Running. Signed in to Claude". */
export function computerLine(): string {
  const mine = computer();
  if (!mine) return !isAdmin() ? "Only admins can set up cloud work" : computerUnread() ? "Couldn't check it" : "Checking…";
  const names = [mine.signins.claude ? "Claude" : "", mine.signins.chatgpt ? "ChatGPT" : ""].filter(Boolean);
  if (!mine.id || names.length === 0) return "Not signed in yet";
  const state = stateOf(cloud().find((w) => w.workspace_id === mine.id)).label;
  return `${state}. Signed in to ${names.join(" and ")}`;
}

export function Computer() {
  const s = useSignins("computer");
  const mine = () => s.sourceOf();
  const copies = () => ownWorkspaces(cloud(), session()?.user?.id).filter((w) => w.workspace_id !== mine()?.workspace_id);
  const awake = () => copies().filter((w) => stateOf(w).online).length;
  const tasksOn = (id: string) => {
    const n = threads().filter((t) => t.machine_id === id).length;
    return n === 1 ? "1 task" : `${n} tasks`;
  };
  const own = ownComputers;
  return (
    <View testID="computer-page" class="flex-1">
      <PaneHeader title="Your computer" subtitle={mine() ? `${stateOf(mine() ?? undefined).label}. It sleeps when nothing uses it.` : "In the cloud"} onBack={() => go({ name: "home" })} />
      <PaneBody measure="list">
        <Note>What you sign in to here, every new task starts signed in to.</Note>
        <If when={isAdmin()}>
          <View class="gap-1">
            <SectionLabel>Signed in</SectionLabel>
            <SigninRows of={s} />
          </View>
        </If>
        <If when={!isAdmin()}>
          <Meta>Only admins can set up cloud work.</Meta>
        </If>
        <ListGroup label="In the cloud" flat>
          <ListRow
            task
            chevron
            testID="workspaces-open"
            row={{ title: copies().length === 1 ? "1 task copy" : `${copies().length} task copies`, subtitle: awake() ? `${awake()} running` : "None running" }}
            fields={["title", "subtitle"]}
            onPress={() => go({ name: "workspaces" })}
          />
          <If when={mayCopy(mine())}>
            <ListRow
              task
              chevron
              testID="computer-copy"
              row={{ title: "New task with everything on it", subtitle: "Its files too, not only your sign-ins" }}
              fields={["title", "subtitle"]}
              onPress={() => openCopy(mine()!)}
            />
          </If>
          <If when={!!mine()}>
            <ListRow
              task
              chevron
              testID="computer-details"
              row={{ title: "Details", subtitle: "Its size, what it can reach, and each agent's own sign-in" }}
              fields={["title", "subtitle"]}
              onPress={() => go({ name: "workspace", id: mine()!.workspace_id })}
            />
          </If>
        </ListGroup>
        <ListGroup label="Your own computers" flat>
          <Each of={own()} key={(m) => m.machine_id}>
            {(m) => (
              <ListRow
                task
                chevron
                testID={`computer-machine-${m().machine_id}`}
                row={{
                  title: machineName(m().machine_id),
                  subtitle: [machinePresence(m()).label, tasksOn(m().machine_id)].join(" · "),
                  status: machinePresence(m()).status,
                  statusLabel: machinePresence(m()).label,
                }}
                fields={["status", "title", "subtitle"]}
                onPress={() => go({ name: "machine", id: m().machine_id })}
              />
            )}
          </Each>
          <ListRow
            task
            chevron
            testID="computer-add"
            row={{ title: own().length > 0 ? "Add another computer" : "Use your own computer too", subtitle: "Optional. Needs a small install" }}
            fields={["title", "subtitle"]}
            onPress={() => go({ name: "device", code: "" })}
          />
        </ListGroup>
      </PaneBody>
    </View>
  );
}
