// The signed-in home (standard §5, §7 Home / Needs you): on wide screens the sidebar (Needs you,
// then one section per machine with its sessions, then Settings and the account) beside the main
// pane; on phones the grouped lists (Needs you, Working, Idle, …, then Machines). What shows, and in
// what order, comes from the layout (config/defaults.ts). Workspaces (cloud sandboxes, M7-012a) has
// its own row after the machines on both.

import { Scroll, Text, View } from "nsh";
import { Button as BaseButton, Menu, MenuItem, MenuSeparator } from "nsh/base";
import {
  AppMark,
  Count,
  Display,
  EmptyState,
  IconButton,
  LetterTile,
  ListGroup,
  type ListNav,
  listNav,
  ListRow,
  Meta,
  Note,
  paletteKey,
  type RowData,
  Sidebar,
  SidebarAction,
  SidebarRow,
  SidebarSection,
  Title,
} from "../components";
import { Icon } from "../components/Button";
import { modsIn } from "../config/mods";
import { keyLabel, layout, settings, sidebarHidden } from "../config/ui";
import { type Machine, session, type ThreadRow } from "../hub";
import { age, groupThreads, machinePresence, rowTime, STATUS, statusLine, threadStatus } from "../status";
import { answered, go, listError, loaded, machineName, machines, route, threads, titleOf } from "../store";
import { Approval } from "./Approval";
import { ModHomeSections, ModTrailing } from "./Mods";

const who = () => session()?.user?.display_name ?? "You";
const org = () => session()?.org?.name ?? "";
const waiting = () => threads().filter((t) => threadStatus(t) === "needs_you");
const selectedThread = () => {
  const r = route();
  return r.name === "thread" ? r.id : "";
};

function rowOf(t: ThreadRow): RowData {
  const status = threadStatus(t);
  return {
    title: titleOf(t),
    subtitle: statusLine(t),
    machine: machineName(t.machine_id),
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

// ---- wide: the sidebar ------------------------------------------------------------------------

const selectedMachine = () => {
  const r = route();
  return r.name === "machine" ? r.id : "";
};
const inWorkspaces = () => ["workspaces", "new-workspace", "workspace", "terminal"].includes(route().name);

/** The sidebar rows in the order the arrows walk them: Needs you, then each machine and its sessions. */
const navOrder = () => {
  const ids: string[] = [];
  if (layout().sidebar.sections.some((s) => s.id === "needs-you" && s.visible)) ids.push(...waiting().map((t) => `needs-${t.thread_id}`));
  if (layout().sidebar.sections.some((s) => s.id === "machines" && s.visible)) {
    for (const m of machines()) {
      ids.push(`machine-open-${m.machine_id}`);
      ids.push(...threads().filter((t) => t.machine_id === m.machine_id).map((t) => `session-${t.thread_id}`));
    }
  }
  return ids;
};

function MachineSection(props: { machine: Machine; nav: ListNav }) {
  const presence = () => machinePresence(props.machine);
  const sessions = () => threads().filter((t) => t.machine_id === props.machine.machine_id);
  return (
    <SidebarSection
      testID={`machine-${props.machine.machine_id}`}
      headerTestID={`machine-open-${props.machine.machine_id}`}
      nav={props.nav}
      navId={`machine-open-${props.machine.machine_id}`}
      accessibilityLabel={`${machineName(props.machine.machine_id)}, ${presence().label}`}
      label={machineName(props.machine.machine_id)}
      tile={machineName(props.machine.machine_id)}
      status={presence().status}
      statusLabel={presence().label}
      statusTestID={`presence-${props.machine.machine_id}`}
      dim={!presence().online}
      selected={selectedMachine() === props.machine.machine_id}
      onPress={() => go({ name: "machine", id: props.machine.machine_id })}
    >
      <Each of={sessions()} key={(t) => t.thread_id}>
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
      <If when={sessions().length === 0}>
        <Text class="px-5 py-1 text-meta text-muted-foreground">No sessions</Text>
      </If>
    </SidebarSection>
  );
}

export function HomeSidebar(props: { onPalette: () => void; onSignOut: () => void }) {
  const visible = (id: string) => layout().sidebar.sections.filter((s) => s.visible).some((s) => s.id === id);
  const sections = () => layout().sidebar.sections.filter((s) => s.visible).map((s) => s.id);
  const nav = listNav(navOrder);
  return (
    <Sidebar
      testID="sidebar"
      nav={nav}
      header={
        <View class="h-12 flex-row items-center gap-2 pl-4 pr-2">
          <AppMark />
          <Text class="flex-1 truncate text-row font-semibold text-foreground">Laelaps</Text>
          <BaseButton
            testID="palette-open"
            accessibilityLabel={`Search and commands, ${paletteKey()}`}
            onPress={props.onPalette}
            class="h-6 flex-row items-center gap-1 rounded-sm border border-border px-1.5 hover:border-border-strong hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
          >
            <Icon name="search" tone="muted-foreground" class="size-3" />
            <Text class="text-label font-medium text-muted-foreground">{paletteKey()}</Text>
          </BaseButton>
          <IconButton testID="sidebar-hide" icon="sidebar" label={`Hide the sidebar  ${keyLabel("sidebar.toggle")}`} onPress={() => sidebarHidden.set(true)} />
        </View>
      }
      footer={
        <View class="flex-row items-center gap-1 border-t border-sidebar-border px-2 py-2">
          <AccountMenu onSignOut={props.onSignOut} />
          <IconButton testID="settings" icon="settings" label="Settings" onPress={() => go({ name: "settings" })} />
        </View>
      }
    >
      <View class="gap-1 pt-1">
        <Each of={sections()}>
          {(id) =>
            id() === "needs-you" ? (
              <If when={visible("needs-you") && waiting().length > 0}>
                <SidebarSection label="Waiting for you" trailing={<Count value={waiting().length} attention />}>
                  <Each of={waiting()} key={(t) => t.thread_id}>
                    {(t) => (
                      <SidebarRow
                        testID={`needs-${t().thread_id}`}
                        nav={nav}
                        navId={`needs-${t().thread_id}`}
                        row={{ ...rowOf(t()), statusTestID: undefined }}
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
              <View>
                <Each of={machines()} key={(m) => m.machine_id}>
                  {(m) => <MachineSection machine={m()} nav={nav} />}
                </Each>
                <SidebarAction testID="device" icon="plus" label="Add a computer" onPress={() => go({ name: "device", code: "" })} />
                <View class="pt-3">
                  <SidebarSection
                    label="Workspaces"
                    tile="Workspaces"
                    headerTestID="workspaces-open"
                    accessibilityLabel="Workspaces: cloud sandboxes"
                    selected={inWorkspaces()}
                    onPress={() => go({ name: "workspaces" })}
                  />
                </View>
              </View>
            )
          }
        </Each>
      </View>
    </Sidebar>
  );
}

/** The approvals waiting on a person, as cards: the wide main pane's home, and the phone's top group. */
function WaitingCard(props: { thread: ThreadRow }) {
  return (
    <View class="gap-3 rounded-lg border border-border bg-card p-4">
      <View class="flex-row items-center gap-2">
        <View class="flex-1">
          <IconlessLink testID={`open-${props.thread.thread_id}`} label={titleOf(props.thread)} onPress={() => go({ name: "thread", id: props.thread.thread_id })} />
          <Meta>{`${machineName(props.thread.machine_id)}${age(props.thread.updated_at) ? ` · ${age(props.thread.updated_at)}` : ""}`}</Meta>
        </View>
      </View>
      <Each of={props.thread.pending_interrupts ?? []} key={(i) => i.interrupt_id}>
        {(interrupt) => (
          <Approval
            layout="compact"
            threadId={props.thread.thread_id}
            interruptId={interrupt().interrupt_id}
            title={interrupt().title ?? "Approval"}
            options={interrupt().options}
          />
        )}
      </Each>
    </View>
  );
}

function IconlessLink(props: { label: string; testID?: string; onPress: () => void }) {
  return (
    <BaseButton testID={props.testID} onPress={props.onPress} class="self-start rounded-sm focus-visible:outline-2 focus-visible:outline-ring">
      <Text class="text-body font-medium text-foreground">
        {props.label}
      </Text>
    </BaseButton>
  );
}

/** The wide main pane with nothing selected: what needs you, or one muted line. */
export function MainHome() {
  return (
    <View class="flex-1">
      {() =>
        waiting().length === 0 ? (
          <View class="flex-1">
            <If when={modsIn("home.section").length > 0}>
              <View class="gap-4 px-6 pt-6">
                <ModHomeSections />
              </View>
            </If>
            <EmptyState testID="nothing-needs-you" text={`Nothing is waiting for you. Pick a session, or press ${paletteKey()}.`} />
          </View>
        ) : (
          <View class="flex-1 gap-4 p-6">
            <View class="flex-row items-baseline gap-2">
              <Title>Waiting for you</Title>
              <Count value={waiting().length} attention />
            </View>
            <Notes />
            <View class="w-full max-w-[760px] gap-3">
              <Each of={waiting()} key={(t) => t.thread_id}>
                {(t) => <WaitingCard thread={t()} />}
              </Each>
            </View>
            <ModHomeSections />
          </View>
        )
      }
    </View>
  );
}

function Notes() {
  return (
    <>
      <If when={listError()}>
        <Text class="text-meta text-destructive">{listError()}</Text>
      </If>
      <If when={answered()}>
        <Text testID="answered" class="text-meta text-muted-foreground truncate">
          {answered()}
        </Text>
      </If>
    </>
  );
}

// ---- narrow: the phone home -------------------------------------------------------------------

export function PhoneHome(props: { onSignOut: () => void }) {
  const groups = () => groupThreads(threads());
  const shown = (id: string) => layout().home.groups.some((g) => g.id === id && g.visible);
  const order = () => layout().home.groups.filter((g) => g.visible).map((g) => g.id);
  return (
    <Scroll class="flex-1">
      <View class="gap-6 px-4 pb-10 pt-4">
        <View class="flex-row items-center gap-3">
          <View class="flex-1 gap-0.5">
            <Display>Laelaps</Display>
            <Meta>{org() ? `${who()} · ${org()}` : who()}</Meta>
          </View>
          <AccountMenu compact onSignOut={props.onSignOut} />
        </View>
        <Notes />
        <Each of={order()}>
          {(id) =>
            id() === "machines" ? (
              <ListGroup
                label="Machines"
                footer={
                  <View class="flex-row px-4">
                    <SidebarAction testID="device" icon="plus" label="Add a computer" onPress={() => go({ name: "device", code: "" })} />
                  </View>
                }
              >
                <If when={machines().length === 0 && loaded()}>
                  <View class="px-4 py-3">
                    <Note>No machines yet. Run `laelaps login` and `laelaps rc` on a computer.</Note>
                  </View>
                </If>
                <Each of={machines()} key={(m) => m.machine_id}>
                  {(m) => {
                    const presence = () => machinePresence(m());
                    const harnesses = () => m().capabilities?.harnesses?.join(", ") ?? "";
                    return (
                      <ListRow
                        testID={`machine-${m().machine_id}`}
                        row={{
                          title: machineName(m().machine_id),
                          subtitle: harnesses() ? `${presence().label} · ${harnesses()}` : presence().label,
                          tile: machineName(m().machine_id),
                          status: presence().status,
                          statusLabel: presence().label,
                          statusTestID: `presence-${m().machine_id}`,
                        }}
                        fields={["tile", "title", "subtitle", "status"]}
                        dim={!presence().online}
                        onPress={() => go({ name: "machine", id: m().machine_id })}
                      />
                    );
                  }}
                </Each>
              </ListGroup>
            ) : (
              <Each of={groups().filter((g) => g.status === id() && shown(id()))}>
                {(group) => (
                  <ListGroup
                    label={STATUS[group().status].label}
                    count={group().threads.length}
                    attention={group().status === "needs_you"}
                  >
                    <Each of={group().threads} key={(t) => t.thread_id}>
                      {(t) => (
                        <ListRow
                          testID={group().status === "needs_you" ? `open-${t().thread_id}` : `session-${t().thread_id}`}
                          row={rowOf(t())}
                          fields={
                            // An open approval shows its own words under the row, so the row keeps to its machine.
                            (t().pending_interrupts ?? []).length > 0 ? layout().home.row.filter((f) => f !== "subtitle") : layout().home.row
                          }
                          onPress={() => go({ name: "thread", id: t().thread_id })}
                        >
                          <If when={group().status === "needs_you"}>
                            <Each of={t().pending_interrupts ?? []} key={(i) => i.interrupt_id}>
                              {(interrupt) => (
                                <Approval
                                  layout="compact"
                                  class="pb-3 pl-7 pr-4"
                                  threadId={t().thread_id}
                                  interruptId={interrupt().interrupt_id}
                                  title={interrupt().title ?? "Approval"}
                                  options={interrupt().options}
                                />
                              )}
                            </Each>
                          </If>
                        </ListRow>
                      )}
                    </Each>
                  </ListGroup>
                )}
              </Each>
            )
          }
        </Each>
        <ListGroup label="Cloud">
          <ListRow
            testID="workspaces-open"
            row={{ title: "Workspaces", subtitle: "Start work from your repos, sign in to Claude", tile: "Workspaces" }}
            fields={["tile", "title", "subtitle"]}
            onPress={() => go({ name: "workspaces" })}
          />
        </ListGroup>
        <If when={threads().length === 0 && loaded()}>
          <EmptyState text="Nothing is waiting for you. No sessions yet." />
        </If>
        <ModHomeSections />
      </View>
    </Scroll>
  );
}
