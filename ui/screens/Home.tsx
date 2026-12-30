// The signed-in home (standard §5, §7 Home): the task box first, then one list of tasks: what waits for
// you, what is working, and the rest under Earlier; the person's own computers and Your computer come
// last. On wide screens the same list is the sidebar, and the main pane holds the box and the questions
// that wait. What shows, and in what order, comes from the layout (config/defaults.ts).
//
// Focused (IDEA-028) is the same home with ideas first: the box starts an idea, and what somebody who
// thinks in ideas seldom needs (the task box, computers, Context) is one press away, never gone.

import { effect, safeArea, Scroll, signal, Text, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import {
  AppMark,
  Button,
  Count,
  Icon,
  IconButton,
  isWide,
  LetterTile,
  ListGroup,
  type ListNav,
  listNav,
  ListRow,
  MarkStrip,
  Meta,
  paletteKey,
  type RowData,
  Sidebar,
  SidebarAction,
  SidebarRow,
  SidebarSection,
  Title,
  Trail,
} from "../components";
import { modsIn } from "../config/mods";
import type { RowField } from "../config/defaults";
import { setView, viewSaid } from "../config/profile";
import { focused, keyLabel, layout, settings, sidebarHidden } from "../config/ui";
import { type Machine, session, type ThreadRow } from "../hub";
import { ideas, ideasOn } from "../ideas";
import { age, machinePresence, rowTime, STATUS, statusLine, threadStatus } from "../status";
import { answered, computer, go, isAdmin, listed, listedAt, listError, loaded, machineName, openTask, ownComputers, page, placeOf, threads, titleOf } from "../store";
import { Approval } from "./Approval";
import { boxWanted, draft, launchError, launching, openBox } from "./draft";
import { ModHomeSections, ModTrailing } from "./Mods";
import { ContextLink } from "./Context";
import { IdeaRows, IdeasLink, NewIdea, startTyped } from "./Ideas";
import { computerLine } from "./Setup";
import { TaskBox } from "./TaskBox";
import { ideaWaits } from "../transcript";

const who = () => session()?.user?.display_name ?? "You";
const org = () => session()?.org?.name ?? "";
const waiting = () => listed().filter((t) => threadStatus(t) === "needs_you");
const working = () => listed().filter((t) => threadStatus(t) === "working");
/** Everything else, newest first. */
const earlier = () =>
  listed()
    .filter((t) => !["needs_you", "working"].includes(threadStatus(t)))
    // Where ideas come first they have a list of their own, and this would name each one twice.
    .filter((t) => !t.idea?.now || !ideasFirst())
    .sort((a, b) => (b.updated_at ?? "").localeCompare(a.updated_at ?? ""));
const own = ownComputers;
/** Nothing of the person's own is here, whatever the others have. */
const nothingOwn = () => threads().every((t) => !!t.person);
/** Earlier tasks shown before "Show more". */
const EARLIER = 12;

// ---- focused (IDEA-028) ------------------------------------------------------------------------

/** Ideas come first: Focused is on, and this hub has ideas. */
const ideasFirst = () => focused() && ideasOn() === true;
/** Ideas and earlier tasks that show there before one asks for more. */
const FEW = 5;
/** What Focused keeps behind More is open. */
const moreOpen = signal(false);
/** What a task's row says there: not which computer, branch or folder it is in. */
const TECHNICAL: RowField[] = ["machine", "branch", "path", "agent"];
const plain = (fields: RowField[]) => (focused() ? fields.filter((f) => !TECHNICAL.includes(f)) : fields);
/** The task box was asked for, or holds something. */
const codeOpen = signal(false);
const codeShown = () => !ideasFirst() || codeOpen() || boxWanted() || !!draft.prompt().trim() || draft.files.list().length > 0 || !!launching() || !!launchError();

/** The box an idea starts in, and the task box one press under it. */
function IdeasFirst(props: { roomy?: boolean }) {
  // The box takes the wish for it as it opens, and stays.
  effect(() => {
    if (boxWanted()) codeOpen.set(true);
  });
  return (
    <View class="gap-5">
      <NewIdea />
      <If when={isAdmin() && codeShown()}>
        <View testID="code-box" class="gap-2">
          <Text class="text-row font-medium text-foreground">Have code written</Text>
          <TaskBox placeholder="Fix a bug, add a page, answer a question" roomy={props.roomy} other={startTyped} />
        </View>
      </If>
      {/* The sidebar has it where there is one. */}
      <If when={isAdmin() && !codeShown() && (!props.roomy || sidebarHidden())}>
        <Button testID="code-open" variant="ghost" size={props.roomy ? "sm" : "md"} class="self-start" label="Have code written" onPress={openBox} />
      </If>
    </View>
  );
}

/** The newest ideas, on the home itself. */
function NewestIdeas() {
  return (
    <If when={ideas().length > 0}>
      <ListGroup testID="home-ideas" label="Ideas" flat>
        <IdeaRows most={FEW} />
        {/* Without the sidebar this is the way there, and to what was deleted. */}
        <If when={ideas().length > FEW || !isWide()}>
          <Button testID="home-ideas-all" variant="ghost" size="sm" class="self-start" label="All ideas" onPress={() => go({ name: "ideas" })} />
        </If>
      </ListGroup>
    </If>
  );
}

/** Which of the two somebody new wants, asked once. Settings has it later. */
function HowMuch() {
  const unsaid = () => {
    // Read again when a choice, or a profile that names it, comes in.
    settings();
    return !viewSaid();
  };
  const ways = [
    { id: "focused", label: "Ideas first", detail: "A box for your idea, and your ideas. Everything else is one press away." },
    { id: "full", label: "Everything", detail: "Tasks, computers and ideas side by side." },
  ] as const;
  return (
    <If when={unsaid() && ideasOn() === true && loaded() && nothingOwn() && ideas().length === 0}>
      <View testID="how-much" class="gap-3 rounded-md bg-card p-4">
        <View class="gap-0.5">
          <Text class="text-body font-semibold text-foreground max-wide:text-input">How much do you want to see?</Text>
          <Text class="text-row text-muted-foreground">Both can do the same things. You can change it in Settings.</Text>
        </View>
        <Each of={ways}>
          {(way) => (
            <BaseButton
              testID={`how-much-${way().id}`}
              onPress={() => void setView(way().id)}
              class="min-h-11 gap-0.5 rounded-md bg-raised px-3.5 py-2.5 hover:bg-accent active:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
            >
              <Text class="text-body font-medium text-foreground max-wide:text-input">{way().label}</Text>
              <Text class="text-row text-muted-foreground">{way().detail}</Text>
            </BaseButton>
          )}
        </Each>
      </View>
    </If>
  );
}
const selectedThread = () => {
  const r = page();
  if (r.name === "idea") return threads().find((t) => t.idea?.now && t.idea.id === r.id)?.thread_id ?? "";
  return r.name === "thread" ? r.id : "";
};

function rowOf(t: ThreadRow): RowData {
  const status = threadStatus(t);
  return {
    title: titleOf(t),
    subtitle: statusLine(t),
    machine: placeOf(t.machine_id),
    age: rowTime(t.updated_at, settings().times),
    status,
    statusLabel: STATUS[status].label,
    pill: STATUS[status].pill,
    statusTestID: `status-${t.thread_id}`,
  };
}

/** The account's menu: Members, Notifications, (Settings on phones) and Sign out. */
export function AccountMenu(props: { compact?: boolean; onSignOut: () => void }) {
  const item = "h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent";
  return (
    <Menu
      placement={props.compact ? "bottom" : "top"}
      align={props.compact ? "end" : "start"}
      offset={6}
      popupClass="min-w-52 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]"
      backdropClass="bg-scrim"
      trigger={
        props.compact ? (
          <View testID="account" accessibilityLabel={`Account: ${who()}`} class="size-11 items-center justify-center rounded-md">
            <LetterTile name={who()} size="lg" />
          </View>
        ) : (
          <View testID="account" class="min-h-11 flex-1 flex-row items-center gap-2 rounded-md px-2 hover:bg-accent/60 aria-expanded:bg-accent">
            <LetterTile name={who()} />
            <View class="flex-1">
              <Text class="text-row font-medium text-foreground truncate">
                {who()}
              </Text>
              <If when={org()}>
                <Text class="text-meta text-muted-foreground truncate">
                  {org()}
                </Text>
              </If>
            </View>
          </View>
        )
      }
    >
      <MenuItem testID="members" class={item} onSelect={() => go({ name: "members" })}>
        <Text>Members</Text>
      </MenuItem>
      <MenuItem testID="notifications" class={item} onSelect={() => go({ name: "settings" })}>
        <Text>Notifications</Text>
      </MenuItem>
      <If when={props.compact}>
        <MenuItem testID="settings-item" class={item} onSelect={() => go({ name: "settings" })}>
          <Text>Settings</Text>
        </MenuItem>
      </If>
      <MenuSeparator class="-mx-1 my-1 h-px bg-border" />
      <MenuItem testID="signout" destructive class={`${item} data-destructive:text-destructive`} onSelect={props.onSignOut}>
        <Text>Sign out</Text>
      </MenuItem>
    </Menu>
  );
}

// ---- what the home says ----------------------------------------------------------------------

/** What went wrong with the lists, in plain words, and what came of the last answer. */
function Notes() {
  const since = () => {
    const at = listedAt();
    if (!at) return "";
    const ago = age(new Date(at).toISOString());
    return ago === "now" ? ", and this list is from just now" : `, and this list is from ${ago} ago`;
  };
  return (
    <>
      <If when={listError()}>
        <View testID="list-error" class="gap-0.5 rounded-md bg-raised px-4 py-3">
          <View class="flex-row items-center gap-2">
            <Text class="shrink text-body font-medium text-foreground max-wide:text-input">{listError()}</Text>
            <Trail />
          </View>
          <Text class="text-row text-muted-foreground">{`Your tasks keep running${since()}.`}</Text>
        </View>
      </If>
      <If when={answered()}>
        <Text testID="answered" class="text-meta text-muted-foreground truncate">
          {answered()}
        </Text>
      </If>
    </>
  );
}

/** Nothing here yet: the hound, and what to do. */
function NothingYet() {
  return (
    <View testID="nothing-yet" class="items-center gap-3 px-6 py-10">
      <AppMark size="xl" />
      <View class="items-center gap-1">
        <Text class="text-body font-medium text-foreground max-wide:text-input">Nothing running yet</Text>
        <Text class="text-center text-body text-muted-foreground max-wide:text-input">{isAdmin() ? "Write a task above. It runs in a cloud copy of its own." : "Tasks show up here once there are some."}</Text>
      </View>
    </View>
  );
}

// ---- wide: the sidebar ------------------------------------------------------------------------

const selectedMachine = () => {
  const r = page();
  return r.name === "machine" ? r.id : "";
};
const onComputer = () => ["computer", "workspaces", "workspace", "terminal", "setup"].includes(page().name);
const showAll = signal(false);
const shownEarlier = () => (showAll() ? earlier() : earlier().slice(0, ideasFirst() ? FEW : EARLIER));
/** Computers, Context and Your computer: behind More where ideas come first. */
const restShown = () => !ideasFirst() || moreOpen();

/** The sidebar rows in the order the arrows walk them, as the layout orders its sections. */
const navOrder = () =>
  layout()
    .sidebar.sections.filter((s) => s.visible)
    .flatMap((s) =>
      s.id === "needs-you"
        ? waiting().map((t) => `needs-${t.thread_id}`)
        : [...[...working(), ...shownEarlier()].map((t) => `session-${t.thread_id}`), ...(restShown() ? own() : []).map((m) => `machine-open-${m.machine_id}`)],
    );

function TaskSection(props: { label: string; tasks: ThreadRow[]; nav: ListNav }) {
  return (
    <SidebarSection label={props.label}>
      <Each of={props.tasks} key={(t) => t.thread_id}>
        {(t) => (
          <SidebarRow
            testID={`session-${t().thread_id}`}
            nav={props.nav}
            navId={`session-${t().thread_id}`}
            row={rowOf(t())}
            fields={plain(layout().sidebar.row)}
            selected={selectedThread() === t().thread_id}
            onPress={() => openTask(t())}
            trailing={<ModTrailing thread={t()} />}
          />
        )}
      </Each>
    </SidebarSection>
  );
}

function OwnComputer(props: { machine: Machine; nav: ListNav }) {
  const presence = () => machinePresence(props.machine);
  const id = () => props.machine.machine_id;
  return (
    <View testID={`machine-${id()}`}>
      <SidebarRow
        testID={`machine-open-${id()}`}
        nav={props.nav}
        navId={`machine-open-${id()}`}
        accessibilityLabel={`${machineName(id())}, ${presence().label}`}
        row={{ title: machineName(id()), status: presence().status, statusLabel: presence().label, statusTestID: `presence-${id()}` }}
        fields={["status", "title"]}
        selected={selectedMachine() === id()}
        onPress={() => go({ name: "machine", id: id() })}
      />
    </View>
  );
}

export function HomeSidebar(props: { onPalette: () => void; onSignOut: () => void }) {
  const sections = () => layout().sidebar.sections.filter((s) => s.visible).map((s) => s.id);
  const nav = listNav(navOrder);
  return (
    <Sidebar
      testID="sidebar"
      nav={nav}
      header={
        <View class="gap-2 pb-1">
          <View class="h-12 flex-row items-center gap-2 pl-4 pr-2">
            <AppMark />
            <Text class="flex-1 truncate text-row font-semibold text-foreground">Laelaps</Text>
            <BaseButton
              testID="palette-open"
              accessibilityLabel={`Search and commands, ${paletteKey()}`}
              onPress={props.onPalette}
              class="h-6 flex-row items-center gap-1 rounded-sm px-1.5 hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
            >
              <Icon name="search" tone="muted-foreground" class="size-3" />
              <Text class="text-label font-medium text-muted-foreground">{paletteKey()}</Text>
            </BaseButton>
            <IconButton testID="sidebar-hide" icon="sidebar" label={`Hide the sidebar  ${keyLabel("sidebar.toggle")}`} onPress={() => sidebarHidden.set(true)} />
          </View>
          <If when={isAdmin()}>
            <BaseButton
              testID="new-task"
              onPress={openBox}
              class="mx-3 h-9 flex-row items-center gap-2 rounded-md bg-raised px-3 hover:bg-accent active:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
            >
              <Text class="font-mono text-row font-medium text-attention">❯</Text>
              <Text class="text-row font-medium text-foreground">{ideasFirst() ? "Have code written" : "New task"}</Text>
            </BaseButton>
          </If>
          <IdeasLink />
        </View>
      }
      footer={
        <View class="border-t border-sidebar-border">
          <If when={restShown()}>
            <ContextLink />
            <BaseButton
              testID="computer-open"
              accessibilityLabel={`Your computer. ${computerLine()}`}
              selected={onComputer()}
              onPress={() => go({ name: "computer" })}
              class="min-h-12 flex-row items-center gap-3 px-4 py-2 hover:bg-accent/60 selected:bg-sidebar-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
            >
              <MarkStrip />
              <View class="flex-1">
                <Text class="text-row font-medium text-foreground">Your computer</Text>
                <Text class="text-meta text-muted-foreground truncate">{computerLine()}</Text>
              </View>
            </BaseButton>
          </If>
          <View class="flex-row items-center gap-1 px-2 pb-2">
            <AccountMenu onSignOut={props.onSignOut} />
            <IconButton testID="settings" icon="settings" label="Settings" onPress={() => go({ name: "settings" })} />
          </View>
        </View>
      }
    >
      <View class="gap-1 pt-1">
        <Each of={sections()}>
          {(id) =>
            id() === "needs-you" ? (
              <If when={waiting().length > 0}>
                <SidebarSection label="Waiting for you" attention>
                  <Each of={waiting()} key={(t) => t.thread_id}>
                    {(t) => (
                      <SidebarRow
                        you
                        testID={`needs-${t().thread_id}`}
                        nav={nav}
                        navId={`needs-${t().thread_id}`}
                        row={rowOf(t())}
                        fields={["status", "title", "subtitle", "age"]}
                        selected={selectedThread() === t().thread_id}
                        onPress={() => openTask(t())}
                        trailing={<ModTrailing thread={t()} />}
                      />
                    )}
                  </Each>
                </SidebarSection>
              </If>
            ) : (
              <View class="gap-1">
                <If when={working().length > 0}>
                  <TaskSection label="Working" tasks={working()} nav={nav} />
                </If>
                <If when={earlier().length > 0}>
                  <TaskSection label="Earlier" tasks={shownEarlier()} nav={nav} />
                </If>
                <If when={earlier().length > shownEarlier().length}>
                  <SidebarAction testID="earlier-more" icon="chevron-down" label={`Show ${earlier().length - shownEarlier().length} more`} onPress={() => showAll.set(true)} />
                </If>
                <If when={restShown()}>
                  <SidebarSection label="Your own computers">
                    <Each of={own()} key={(m) => m.machine_id}>
                      {(m) => <OwnComputer machine={m()} nav={nav} />}
                    </Each>
                    <SidebarAction testID="device" icon="plus" label="Add a computer" onPress={() => go({ name: "device", code: "" })} />
                  </SidebarSection>
                </If>
              </View>
            )
          }
        </Each>
        {/* Whatever sections a layout hides, this one stays: the foot of the sidebar opens with it too. */}
        <If when={ideasFirst()}>
          <View class="pt-2">
            <SidebarAction testID="more-open" icon={moreOpen() ? "chevron-down" : "chevron"} label={moreOpen() ? "Less" : "More"} onPress={() => moreOpen.set(!moreOpen())} />
            <If when={moreOpen()}>
              <SidebarAction testID="view-all" icon="expand" label="Always show everything" onPress={() => void setView("full")} />
            </If>
          </View>
        </If>
      </View>
    </Sidebar>
  );
}

/** One question that waits, under its task's title: the wide main pane's home. */
function WaitingCard(props: { thread: ThreadRow }) {
  return (
    <View class="gap-2">
      <View class="flex-row items-baseline gap-2">
        <BaseButton
          testID={`open-${props.thread.thread_id}`}
          onPress={() => openTask(props.thread)}
          class="rounded-sm focus-visible:outline-2 focus-visible:outline-ring"
        >
          <Text class="text-body font-medium text-foreground">{titleOf(props.thread)}</Text>
        </BaseButton>
        <Meta>{[!focused() && placeOf(props.thread.machine_id), age(props.thread.updated_at)].filter(Boolean).join(" · ")}</Meta>
      </View>
      <Each of={props.thread.pending_interrupts ?? []} key={(i) => i.interrupt_id}>
        {(interrupt) =>
          ideaWaits(interrupt().title) ? (
            <View class="flex-row items-center gap-3">
              <Text class="flex-1 text-body text-foreground">{ideaWaits(interrupt().title)}</Text>
              <Button size="sm" label="Look and answer" onPress={() => openTask(props.thread)} />
            </View>
          ) : (
            <Approval threadId={props.thread.thread_id} interruptId={interrupt().interrupt_id} title={interrupt().title ?? "The agent asks"} options={interrupt().options} />
          )
        }
      </Each>
    </View>
  );
}

/** The wide main pane with nothing selected: the task box, then the questions that wait. */
export function MainHome() {
  return (
    <Scroll class="flex-1">
      <View class="w-full max-w-[640px] gap-6 self-center px-6 pb-10 pt-16">
        <HowMuch />
        <If when={ideasFirst()}>
          <View class="gap-4">
            <View class="flex-row items-center gap-4">
              <AppMark size="lg" />
              <Title>What's on your mind?</Title>
            </View>
            <IdeasFirst roomy />
          </View>
        </If>
        <If when={!ideasFirst() && isAdmin()}>
          <View class="gap-4">
            <View class="flex-row items-center gap-4">
              <AppMark size="lg" />
              <Title>What should we work on?</Title>
            </View>
            <TaskBox placeholder="Fix a bug, add a page, answer a question" roomy />
            <Meta>Runs in a cloud copy of its own and ends in a draft pull request.</Meta>
          </View>
        </If>
        <Notes />
        <If when={waiting().length > 0}>
          <View class="gap-4 pt-2">
            <View class="flex-row items-baseline gap-2">
              <Text role="header" class="text-row font-medium text-attention">
                Waiting for you
              </Text>
              <Count value={waiting().length} attention />
            </View>
            <Each of={waiting()} key={(t) => t.thread_id}>
              {(t) => <WaitingCard thread={t()} />}
            </Each>
          </View>
        </If>
        <If when={ideasFirst()}>
          <NewestIdeas />
        </If>
        <If when={threads().length === 0 && loaded() && !ideasFirst()}>
          <NothingYet />
        </If>
        <If when={modsIn("home.section").length > 0}>
          <ModHomeSections />
        </If>
      </View>
    </Scroll>
  );
}

// ---- narrow: the phone home -------------------------------------------------------------------

/** The phone home's groups, from the layout's: idle, done and failed read as one, Earlier. */
const homeGroups = (): ("waiting" | "working" | "earlier" | "machines")[] => {
  const as = { needs_you: "waiting", working: "working", idle: "earlier", done: "earlier", failed: "earlier", machines: "machines" } as const;
  const out: ("waiting" | "working" | "earlier" | "machines")[] = [];
  for (const g of layout().home.groups) if (g.visible && !out.includes(as[g.id])) out.push(as[g.id]);
  return out;
};
/** Which of Earlier's states the layout shows. */
const hidden = (t: ThreadRow) => {
  const status = threadStatus(t) === "stopped" ? "failed" : threadStatus(t);
  return layout().home.groups.some((g) => g.id === status && !g.visible);
};

export function PhoneHome(props: { onSignOut: () => void }) {
  const tasks = (id: string) => (id === "waiting" ? waiting() : id === "working" ? working() : shownEarlier()).filter((t) => !hidden(t));
  const label = (id: string) => (id === "waiting" ? "Waiting for you" : id === "working" ? "Working" : "Earlier");
  const groups = (ids: () => ReturnType<typeof homeGroups>) => (
    <Each of={ids()}>
      {(id) =>
        id() === "machines" ? (
          <If when={own().length > 0 && restShown()}>
            <ListGroup label="Your own computers" flat>
              <Each of={own()} key={(m) => m.machine_id}>
                {(m) => {
                  const presence = () => machinePresence(m());
                  return (
                    <ListRow
                      task
                      testID={`machine-${m().machine_id}`}
                      row={{
                        title: machineName(m().machine_id),
                        subtitle: presence().label,
                        status: presence().status,
                        statusLabel: presence().label,
                        statusTestID: `presence-${m().machine_id}`,
                      }}
                      fields={["status", "title", "subtitle"]}
                      onPress={() => go({ name: "machine", id: m().machine_id })}
                    />
                  );
                }}
              </Each>
            </ListGroup>
          </If>
        ) : (
          <If when={tasks(id()).length > 0}>
            <ListGroup label={label(id())} attention={id() === "waiting"} flat>
              <Each of={tasks(id())} key={(t) => t.thread_id}>
                {(t) => (
                  <ListRow
                    task
                    you={id() === "waiting"}
                    testID={id() === "waiting" ? `open-${t().thread_id}` : `session-${t().thread_id}`}
                    row={rowOf(t())}
                    fields={plain(layout().home.row)}
                    onPress={() => openTask(t())}
                  />
                )}
              </Each>
              <If when={id() === "earlier" && earlier().length > shownEarlier().length}>
                <Button testID="earlier-more" variant="ghost" size="sm" class="self-start" label={`Show ${earlier().length - shownEarlier().length} more`} onPress={() => showAll.set(true)} />
              </If>
            </ListGroup>
          </If>
        )
      }
    </Each>
  );
  return (
    <View class="flex-1">
      <Scroll class="flex-1">
        <View class="gap-5 px-4 pb-6 pt-2">
          <View class="h-12 flex-row items-center gap-3">
            <AppMark size="lg" />
            <Text role="header" class="flex-1 text-input font-semibold text-foreground">
              Laelaps
            </Text>
            <AccountMenu compact onSignOut={props.onSignOut} />
          </View>
          <Notes />
          <HowMuch />
          <If when={ideasFirst()}>
            <IdeasFirst />
          </If>
          <If when={!ideasFirst()}>
            <If when={isAdmin()}>
              <TaskBox placeholder="What should we work on?" />
            </If>
            <IdeasLink />
          </If>
          {/* What waits for the person stays on top; their ideas come before the rest. */}
          <If when={ideasFirst()}>{groups(() => homeGroups().filter((g) => g === "waiting"))}</If>
          <If when={ideasFirst()}>
            <NewestIdeas />
          </If>
          {groups(() => homeGroups().filter((g) => !ideasFirst() || g !== "waiting"))}
          <If when={threads().length === 0 && loaded() && !ideasFirst()}>
            <NothingYet />
          </If>
          <ModHomeSections />
          <If when={ideasFirst()}>
            <View class="flex-row flex-wrap items-center gap-2">
              <Button testID="more-open" variant="ghost" size="md" class="-ml-4" label={moreOpen() ? "Less" : "More"} onPress={() => moreOpen.set(!moreOpen())} />
              <If when={moreOpen()}>
                <If when={ideas().length === 0}>
                  <Button testID="home-ideas-all" variant="ghost" size="md" label="All ideas" onPress={() => go({ name: "ideas" })} />
                </If>
                <Button testID="view-all" variant="ghost" size="md" label="Always show everything" onPress={() => void setView("full")} />
              </If>
            </View>
          </If>
        </View>
      </Scroll>
      <If when={restShown()}>
        <ContextLink />
        <BaseButton
          testID="computer-open"
          accessibilityLabel={`Your computer. ${computerLine()}`}
          onPress={() => go({ name: "computer" })}
          class="min-h-14 flex-row items-center gap-4 border-t border-border bg-background px-5 pt-2 active:bg-accent"
          style={{ paddingBottom: 10 + safeArea().bottom }}
        >
          <MarkStrip />
          <View class="flex-1">
            <Text class="text-body font-medium text-foreground">Your computer</Text>
            <Text class="text-meta text-muted-foreground truncate">{listError() ? "Not connected" : computerLine()}</Text>
          </View>
          <Icon name="chevron" tone="muted-foreground" />
        </BaseButton>
      </If>
    </View>
  );
}

/** The home's first moment for someone with nothing here: until Your computer has been read, there is
 * no telling whether this is a first visit. */
export const homeUndecided = (unread: boolean) => isAdmin() && nothingOwn() && own().length === 0 && !listError() && !unread && computer() === null;
