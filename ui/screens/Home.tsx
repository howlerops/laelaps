// The signed-in home (standard §5, §7 Home): the task box first, then one list of tasks: what waits for
// you, what is working, and the rest under Earlier; the person's own computers and Your computer come
// last. On wide screens the same list is the sidebar, and the main pane holds the box and the questions
// that wait. What shows, and in what order, comes from the layout (config/defaults.ts).

import { effect, platform, safeArea, Scroll, signal, Text, View } from "nsh";
import { Button as BaseButton, Input, Menu, MenuItem, MenuSeparator } from "nsh/base";
import {
  AppMark,
  Button,
  Count,
  Icon,
  IconButton,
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
} from "../components";
import { modsIn } from "../config/mods";
import { bindKey, keyLabel, layout, settings, sidebarHidden } from "../config/ui";
import { agentLabel, type Machine, session, type ThreadRow } from "../hub";
import { age, machinePresence, rowTime, STATUS, statusLine, threadStatus } from "../status";
import { answered, computer, go, isAdmin, isCloudId, listedAt, listError, loaded, machineName, machines, placeOf, route, threads, titleOf } from "../store";
import { Approval } from "./Approval";
import { lastTask, openTask } from "./draft";
import { ModHomeSections, ModTrailing } from "./Mods";
import { IdeasLink } from "./Ideas";
import { computerLine } from "./Setup";
import { ideaWaits } from "../transcript";

const who = () => session()?.user?.display_name ?? "You";
const org = () => session()?.org?.name ?? "";
const waiting = () => threads().filter((t) => threadStatus(t) === "needs_you");
const working = () => threads().filter((t) => threadStatus(t) === "working");
/** Everything else, newest first. */
const earlier = () =>
  threads()
    .filter((t) => !["needs_you", "working"].includes(threadStatus(t)))
    .sort((a, b) => (b.updated_at ?? "").localeCompare(a.updated_at ?? ""));
const own = () => machines().filter((m) => !isCloudId(m.machine_id));
/** Earlier tasks shown before "Show more". */
const EARLIER = 12;
const selectedThread = () => {
  const r = route();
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

// ---- the task box -----------------------------------------------------------------------------

/** Where a task starts: its words, and what the last one was made with. Start, the chips and the key
 * all open New task with the words in it, so the repo, branch, agent and sign-in show before it goes. */
function TaskBox(props: { placeholder: string; roomy?: boolean }) {
  const words = signal("");
  const last = () => lastTask();
  const more = () => openTask(words());
  effect(() => bindKey("session.send", () => (words().trim() ? more() : undefined), { when: "always" }));
  const chip = "h-8 flex-row items-center gap-1.5 rounded-sm bg-accent px-2.5 hover:opacity-80 focus-visible:outline-2 focus-visible:outline-ring";
  return (
    <View testID="task-box" class="gap-3 rounded-md bg-raised p-3.5">
      <View class="flex-row">
        <Text class="w-6 pt-px font-mono text-body leading-[1.5] text-attention">❯</Text>
        <Input
          testID="home-prompt"
          multiline
          value={words()}
          onChange={(e: { value: string }) => words.set(e.value)}
          placeholder={props.placeholder}
          accessibilityLabel="What should we work on?"
          class={`max-h-40 flex-1 text-body leading-[1.5] text-foreground placeholder:text-muted-foreground max-wide:text-input ${props.roomy ? "min-h-16" : "min-h-6"}`}
        />
      </View>
      <View class="flex-row items-center gap-2">
        <BaseButton testID="task-options" accessibilityLabel={`Repo: ${last().repo || "none chosen"}. Change`} onPress={more} class={`shrink ${chip}`}>
          <Text class={`shrink text-row text-foreground truncate ${last().repo ? "font-mono" : ""}`}>{last().repo ? last().repo.split("/").at(-1) : "Choose a repo"}</Text>
          <Icon name="chevron-down" tone="muted-foreground" class="size-3" />
        </BaseButton>
        <BaseButton testID="task-agent-chip" accessibilityLabel={`Agent: ${agentLabel(last().agent)}. Change`} onPress={more} class={chip}>
          <Text class="text-row text-foreground">{agentLabel(last().agent)}</Text>
          <Icon name="chevron-down" tone="muted-foreground" class="size-3" />
        </BaseButton>
        <View class="flex-1" />
        <If when={platform.desktop}>
          <Text class="font-mono text-label text-muted-foreground">{keyLabel("session.send")}</Text>
        </If>
        <Button testID="home-start" variant="primary" size="sm" label="Start" onPress={more} />
      </View>
    </View>
  );
}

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
          <Text class="text-body font-medium text-foreground max-wide:text-input">{listError()}</Text>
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
  const r = route();
  return r.name === "machine" ? r.id : "";
};
const onComputer = () => ["computer", "workspaces", "workspace", "terminal", "setup"].includes(route().name);
const showAll = signal(false);
const shownEarlier = () => (showAll() ? earlier() : earlier().slice(0, EARLIER));

/** The sidebar rows in the order the arrows walk them, as the layout orders its sections. */
const navOrder = () =>
  layout()
    .sidebar.sections.filter((s) => s.visible)
    .flatMap((s) =>
      s.id === "needs-you"
        ? waiting().map((t) => `needs-${t.thread_id}`)
        : [...[...working(), ...shownEarlier()].map((t) => `session-${t.thread_id}`), ...own().map((m) => `machine-open-${m.machine_id}`)],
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
            fields={layout().sidebar.row}
            selected={selectedThread() === t().thread_id}
            onPress={() => go({ name: "thread", id: t().thread_id })}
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
              onPress={() => openTask("")}
              class="mx-3 h-9 flex-row items-center gap-2 rounded-md bg-raised px-3 hover:bg-accent active:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
            >
              <Text class="font-mono text-row font-medium text-attention">❯</Text>
              <Text class="text-row font-medium text-foreground">New task</Text>
            </BaseButton>
          </If>
          <IdeasLink />
        </View>
      }
      footer={
        <View class="border-t border-sidebar-border">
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
                        onPress={() => go({ name: "thread", id: t().thread_id })}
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
                <SidebarSection label="Your own computers">
                  <Each of={own()} key={(m) => m.machine_id}>
                    {(m) => <OwnComputer machine={m()} nav={nav} />}
                  </Each>
                  <SidebarAction testID="device" icon="plus" label="Add a computer" onPress={() => go({ name: "device", code: "" })} />
                </SidebarSection>
              </View>
            )
          }
        </Each>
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
          onPress={() => go({ name: "thread", id: props.thread.thread_id })}
          class="rounded-sm focus-visible:outline-2 focus-visible:outline-ring"
        >
          <Text class="text-body font-medium text-foreground">{titleOf(props.thread)}</Text>
        </BaseButton>
        <Meta>{[placeOf(props.thread.machine_id), age(props.thread.updated_at)].filter(Boolean).join(" · ")}</Meta>
      </View>
      <Each of={props.thread.pending_interrupts ?? []} key={(i) => i.interrupt_id}>
        {(interrupt) =>
          ideaWaits(interrupt().title) ? (
            <View class="flex-row items-center gap-3">
              <Text class="flex-1 text-body text-foreground">{ideaWaits(interrupt().title)}</Text>
              <Button size="sm" label="Look and answer" onPress={() => go({ name: "thread", id: props.thread.thread_id })} />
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
        <If when={isAdmin()}>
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
        <If when={threads().length === 0 && loaded()}>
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
          <If when={isAdmin()}>
            <TaskBox placeholder="What should we work on?" />
          </If>
          <IdeasLink />
          <Each of={homeGroups()}>
            {(id) =>
              id() === "machines" ? (
                <If when={own().length > 0}>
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
                          fields={layout().home.row}
                          onPress={() => go({ name: "thread", id: t().thread_id })}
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
          <If when={threads().length === 0 && loaded()}>
            <NothingYet />
          </If>
          <ModHomeSections />
        </View>
      </Scroll>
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
    </View>
  );
}

/** The home's first moment for someone with nothing here: until Your computer has been read, there is
 * no telling whether this is a first visit. */
export const homeUndecided = (unread: boolean) => isAdmin() && threads().length === 0 && machines().every((m) => isCloudId(m.machine_id)) && !listError() && !unread && computer() === null;
