// Shared context (client-api.md §5.20): the page with each project's decisions, plans and ideas,
// the cards that ask what to keep, and, on a task, what its agent was told. An entry's whole text
// always shows before it is kept: what a person keeps, every later task reads.

import type { JSX } from "nsh";
import { cleanup, computed, openUrl, Scroll, signal, Text, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { Body, Button, ButtonRow, Count, Dialog, EmptyState, isWide, Meta, Note, PaneBody, PaneHeader, SectionLabel, Sheet, toast } from "../components";
import {
  connectHome,
  contextFailure,
  contextOn,
  createEntry,
  disconnectHome,
  dismissEntry,
  editEntry,
  type Entry,
  entryLine,
  getHome,
  type Home,
  homeLine,
  keepEntry,
  KINDS,
  kindLabel,
  listEntries,
  resolveEntry,
  retireEntry,
  stillTrue,
  type ThreadContext,
  threadContext,
  type Words,
  wordsProblem,
} from "../context";
import { agentLabel, ApiError } from "../hub";
import { go, route } from "../store";

const KNOWLEDGE_OPS = "https://knowledge-ops.fly.dev";
const POLL_MS = 15_000;

/** A dialog on wide screens and a sheet on phones, as Approve a computer is. Its content is made when
 * it opens, so each opening starts afresh. */
function Panel(props: { onClose: () => void; title: string; testID: string; children?: JSX.Element }) {
  return (
    <>
      {() =>
        isWide() ? (
          <Dialog open onClose={props.onClose} title={props.title} testID={props.testID}>
            {props.children}
          </Dialog>
        ) : (
          <Sheet open onClose={props.onClose} title={props.title} testID={props.testID}>
            {props.children}
          </Sheet>
        )
      }
    </>
  );
}

// ---- writing one -------------------------------------------------------------------------------

/** `note`: what else saving it does. `save` reads the entry as it is by then. */
export type Draft = { title: string; action: string; words: Words; note?: string; save: (words: Words) => Promise<unknown>; done: string };

/** A field on a dialog or a sheet, whose ground is `raised` too: only its border shows it. */
const BOX = "rounded-md border border-border bg-raised px-3 text-body text-foreground placeholder:text-muted-foreground focus:border-border-strong focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring max-wide:text-input";

/** Writes or changes an entry: what it is, the line, the details. */
export function Editor(props: { draft: Draft | null; onClose: () => void; onSaved: () => void }) {
  return <>{() => (props.draft ? <EditorPanel draft={props.draft} onClose={props.onClose} onSaved={props.onSaved} /> : null)}</>;
}

function EditorPanel(props: { draft: Draft; onClose: () => void; onSaved: () => void }) {
  const d = props.draft;
  const kind = signal<Words["kind"]>(d.words.kind);
  const line = signal(d.words.title);
  const body = signal(d.words.body);
  const problem = signal("");
  const busy = signal(false);
  const save = async () => {
    const words = { kind: kind(), title: line(), body: body() };
    problem.set(wordsProblem(words));
    if (problem()) return;
    busy.set(true);
    try {
      await d.save(words);
      toast(d.done);
      props.onClose();
    } catch (error) {
      // The words stay, whatever happened; after a conflict the entry is read again below.
      problem.set(error instanceof ApiError && error.status === 409 ? `Someone changed this meanwhile. Your words are still here: press ${d.action} again to use them.` : contextFailure(error));
    }
    busy.set(false);
    props.onSaved();
  };
  return (
    <Panel onClose={props.onClose} title={d.title} testID="context-editor">
      <If when={d.note}>
        <Note testID="context-note">{d.note ?? ""}</Note>
      </If>
      <View role="radiogroup" accessibilityLabel="What it is" class="flex-row flex-wrap gap-2">
        <Each of={KINDS} key={(k) => k.id}>
          {(k) => (
            <Button
              testID={`context-kind-${k().id}`}
              size="sm"
              label={k().label}
              variant={kind() === k().id ? "primary" : "secondary"}
              selected={kind() === k().id}
              onPress={() => kind.set(k().id)}
            />
          )}
        </Each>
      </View>
      <View class="gap-1.5">
        <Text class="text-meta font-medium text-muted-foreground">In one line</Text>
        <Input testID="context-line" value={line()} onChange={(e: { value: string }) => line.set(e.value)} accessibilityLabel="In one line" placeholder="Teumi is the default agent" class={`h-9 max-wide:h-11 ${BOX}`} />
      </View>
      <View class="gap-1.5">
        <Text class="text-meta font-medium text-muted-foreground">Details, if a later task needs them</Text>
        <Input
          testID="context-body"
          multiline
          value={body()}
          onChange={(e: { value: string }) => body.set(e.value)}
          accessibilityLabel="Details"
          class={`min-h-24 py-2 ${BOX}`}
        />
      </View>
      <If when={problem()}>
        <Text testID="context-problem" class="text-body text-destructive">
          {problem()}
        </Text>
      </If>
      <Meta>Every later task on this project can read it, so leave keys and passwords out.</Meta>
      <ButtonRow class="justify-end">
        <Button testID="context-cancel" label="Cancel" onPress={props.onClose} />
        <Button testID="context-save" variant="primary" label={d.action} busy={busy()} disabled={busy()} onPress={() => void save()} />
      </ButtonRow>
    </Panel>
  );
}

// ---- cards -------------------------------------------------------------------------------------

/** What waits for a person, in the gold frame the questions have. */
const CARD = "gap-3 rounded-md border-2 border-attention p-4";

/** An agent's suggestion, whole, with Keep, Edit and Dismiss. It
 * names the entry it would replace. */
export function SuggestionCard(props: { entry: Entry; showTask?: boolean; onEdit: (draft: Draft) => void; onChanged: () => void }) {
  const busy = signal(false);
  const problem = signal("");
  const run = async (call: () => Promise<unknown>, done: string) => {
    busy.set(true);
    problem.set("");
    try {
      await call();
      toast(done);
    } catch (error) {
      problem.set(contextFailure(error));
    }
    busy.set(false);
    props.onChanged();
  };
  const id = props.entry.id;
  const words = (): Words => ({ kind: props.entry.kind, title: props.entry.title, body: props.entry.body });
  return (
    <View testID={`suggestion-${id}`} class={CARD}>
      <Meta>{`${agentLabel(props.entry.agent) || "The agent"} suggests keeping this ${kindLabel(props.entry.kind).toLowerCase()}`}</Meta>
      <View class="gap-1">
        <Body class="font-semibold">{props.entry.title}</Body>
        <If when={props.entry.body}>
          <Body>{props.entry.body}</Body>
        </If>
      </View>
      <If when={props.entry.replaces_title}>
        <Body testID={`suggestion-old-${id}`} class="text-attention">{`Replaces: ${props.entry.replaces_title ?? ""}`}</Body>
      </If>
      <If when={problem()}>
        <Text class="text-body text-destructive">{problem()}</Text>
      </If>
      <ButtonRow>
        <Button testID={`suggestion-keep-${id}`} size="sm" variant="primary" label="Keep" busy={busy()} disabled={busy()} onPress={() => void run(() => keepEntry(props.entry, words()), "Kept")} />
        <Button
          testID={`suggestion-edit-${id}`}
          size="sm"
          label="Edit"
          disabled={busy()}
          onPress={() => {
            const old = props.entry.replaces_title;
            props.onEdit({ title: "Keep this", action: "Keep", words: words(), note: old ? `Replaces: ${old}` : undefined, save: (w) => keepEntry(props.entry, w), done: "Kept" });
          }}
        />
        <Button testID={`suggestion-dismiss-${id}`} size="sm" variant="ghost" label="Dismiss" disabled={busy()} onPress={() => void run(() => dismissEntry(props.entry), "Dismissed")} />
        <If when={props.showTask && props.entry.thread_id}>
          <Button testID={`suggestion-task-${id}`} size="sm" variant="ghost" label="Open the task" onPress={() => go({ name: "thread", id: props.entry.thread_id! })} />
        </If>
      </ButtonRow>
    </View>
  );
}

/** An entry changed here and in knowledge-ops: both copies, and which one stays. */
function BothChangedCard(props: { entry: Entry; onChanged: () => void }) {
  const problem = signal("");
  const pick = async (use: "mine" | "theirs") => {
    try {
      await resolveEntry(props.entry, use);
      toast("Saved");
    } catch (error) {
      problem.set(contextFailure(error));
    }
    props.onChanged();
  };
  const copy = (label: string, title: string, body: string) => (
    <View class="gap-1">
      <Meta>{label}</Meta>
      <Body class="font-semibold">{title}</Body>
      <If when={body}>
        <Body>{body}</Body>
      </If>
    </View>
  );
  const theirs = () => props.entry.theirs ?? {};
  const over = () => theirs().state && theirs().state !== "active";
  return (
    <View testID={`both-${props.entry.id}`} class={CARD}>
      <Body class="font-semibold">Which one is right?</Body>
      {copy(props.entry.state === "kept" ? "In Laelaps" : `In Laelaps, ${props.entry.state}`, props.entry.title, props.entry.body)}
      {copy(over() ? `In knowledge-ops, ${theirs().state}` : "In knowledge-ops", theirs().title ?? "", theirs().text === theirs().title ? "" : (theirs().text ?? ""))}
      <If when={problem()}>
        <Text class="text-body text-destructive">{problem()}</Text>
      </If>
      <ButtonRow>
        <Button testID={`both-mine-${props.entry.id}`} size="sm" label="Use the Laelaps one" onPress={() => void pick("mine")} />
        <Button testID={`both-theirs-${props.entry.id}`} size="sm" label="Use the knowledge-ops one" onPress={() => void pick("theirs")} />
      </ButtonRow>
    </View>
  );
}

// ---- the way in --------------------------------------------------------------------------------

const waitingOf = (list: Entry[]) => list.filter((e) => e.state === "suggested" || e.home === "both_changed");
/** How many entries wait for a person, for the home. */
const asks = signal(0);

/** Reads whether the hub keeps shared context, and how much of it waits. */
export async function readAsks(): Promise<void> {
  if (contextOn() === false) return;
  try {
    asks.set(waitingOf(await listEntries()).length);
  } catch {
    // The next read says it.
  }
}

/** The home's row to this page, above Your computer. Not there on a hub without shared context. */
export function ContextLink() {
  return (
    <If when={contextOn() === true}>
      <BaseButton
        testID="context-open"
        accessibilityLabel={asks() ? `Context. ${asks()} waiting for you` : "Context"}
        selected={route().name === "context"}
        onPress={() => go({ name: "context" })}
        class="min-h-9 flex-row items-center gap-3 border-border px-4 py-2 hover:bg-accent/60 selected:bg-sidebar-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring max-wide:min-h-12 max-wide:border-t max-wide:px-5"
      >
        <Text class="flex-1 text-row font-medium text-foreground max-wide:text-body">Context</Text>
        <If when={asks() > 0}>
          <Count value={asks()} attention />
        </If>
      </BaseButton>
    </If>
  );
}

// ---- the page ----------------------------------------------------------------------------------

export function Context() {
  const entries = signal<Entry[]>([]);
  const home = signal<Home | null>(null);
  const loaded = signal(false);
  const message = signal("");
  const project = signal("");
  const open = signal("");
  const older = signal(false);
  const draft = signal<Draft | null>(null);
  const retiring = signal<Entry | null>(null);
  const connecting = signal(false);
  let alive = true;
  let fresh = true;
  const load = async () => {
    try {
      // Opening the page also has the hub look for what changed in knowledge-ops.
      const [list, h] = await Promise.all([listEntries(fresh), getHome()]);
      fresh = false;
      if (!alive) return;
      entries.set(list);
      asks.set(waitingOf(list).length);
      home.set(h);
      message.set("");
    } catch (error) {
      if (alive && !(error instanceof ApiError && error.status === 401)) message.set("Could not load this. Trying again.");
    }
    if (alive) loaded.set(true);
  };
  void load();
  const timer = setInterval(() => void load(), POLL_MS);
  cleanup(() => {
    alive = false;
    clearInterval(timer);
  });

  const projects = computed(() => [...new Set(entries().map((e) => e.project))].sort());
  const picked = () => (projects().includes(project()) ? project() : (projects()[0] ?? ""));
  const connected = () => home()?.state === "ok";
  const byId = (id: string | null) => entries().find((e) => e.id === id);
  // What waits for a person shows whatever project is picked.
  const waiting = () => waitingOf(entries());
  const kept = (kind: string) => entries().filter((e) => e.project === picked() && e.state === "kept" && e.kind === kind);
  const over = () => entries().filter((e) => e.project === picked() && (e.state === "replaced" || e.state === "retired"));

  const add = (into?: string, old?: Entry) =>
    draft.set({
      title: old ? "Replace this" : "Add to context",
      action: old ? "Replace" : "Keep",
      words: { kind: old?.kind ?? "decision", title: "", body: "" },
      save: (w) => createEntry({ ...w, project: into, replaces: old?.id }),
      note: old ? `Replaces: ${old.title}` : undefined,
      done: old ? "Replaced" : "Kept",
    });
  const retire = async (e: Entry) => {
    retiring.set(null);
    try {
      await retireEntry(e);
      toast("Retired");
    } catch (error) {
      message.set(contextFailure(error));
    }
    await load();
  };

  const row = (e: () => Entry) => (
    <View testID={`entry-${e().id}`} class="border-t border-border first:border-t-0">
      <Button
        testID={`entry-open-${e().id}`}
        variant="ghost"
        class="h-auto min-h-14 w-full items-start justify-start rounded-none px-4 py-3"
        accessibilityLabel={e().title}
        onPress={() => open.set(open() === e().id ? "" : e().id)}
      >
        <View class="flex-1 items-start gap-0.5">
          <Body class={e().state === "kept" ? "font-medium" : "text-muted-foreground"}>{e().title}</Body>
          <Meta>{entryLine(e(), connected())}</Meta>
          <If when={stillTrue(e())}>
            <Text testID={`entry-stale-${e().id}`} class="text-meta text-attention">
              Still true?
            </Text>
          </If>
        </View>
      </Button>
      <If when={open() === e().id}>
        <View class="gap-3 px-4 pb-4">
          <If when={e().body}>
            <Body testID={`entry-body-${e().id}`}>{e().body}</Body>
          </If>
          <If when={e().home_error}>
            <Meta class="text-attention">{`knowledge-ops did not take it: ${e().home_error}. Change it to send it again.`}</Meta>
          </If>
          <If when={byId(e().replaced_by)}>
            <Meta>{`Replaced by: ${byId(e().replaced_by)?.title ?? ""}`}</Meta>
          </If>
          <ButtonRow>
            <If when={e().state === "kept"}>
              <Button
                testID={`entry-edit-${e().id}`}
                size="sm"
                label="Edit"
                onPress={() => {
                  const entry = e();
                  draft.set({ title: "Edit", action: "Save", words: { kind: entry.kind, title: entry.title, body: entry.body }, save: (w) => editEntry(byId(entry.id) ?? entry, w), done: "Saved" });
                }}
              />
              <Button testID={`entry-replace-${e().id}`} size="sm" label="Replace" onPress={() => add(e().project, e())} />
              <Button testID={`entry-retire-${e().id}`} size="sm" variant="ghost" label="Retire" onPress={() => retiring.set(e())} />
            </If>
            <If when={e().thread_id}>
              <Button testID={`entry-task-${e().id}`} size="sm" variant="ghost" label="Open the task" onPress={() => go({ name: "thread", id: e().thread_id! })} />
            </If>
          </ButtonRow>
        </View>
      </If>
    </View>
  );

  return (
    <View testID="context-page" class="flex-1">
      <PaneHeader
        title="Context"
        subtitle="What every new cloud task starts with"
        onBack={() => go({ name: "home" })}
        actions={
          <If when={picked()}>
            <Button testID="context-add" size="sm" icon="plus" label="Add" onPress={() => add(picked())} />
          </If>
        }
      />
      <PaneBody measure="list">
        <If when={message()}>
          <Text testID="context-message" class="text-body text-attention">
            {message()}
          </Text>
        </If>

        <If when={waiting().length > 0}>
          <View testID="context-asks" class="gap-3">
            <SectionLabel class="text-attention">Waiting for you</SectionLabel>
            <Each of={waiting()} key={(e) => e.id}>
              {(e) =>
                e().home === "both_changed" ? (
                  <BothChangedCard entry={e()} onChanged={() => void load()} />
                ) : (
                  <SuggestionCard entry={e()} showTask onEdit={(d) => draft.set(d)} onChanged={() => void load()} />
                )
              }
            </Each>
          </View>
        </If>

        <If when={projects().length > 1}>
          <View role="radiogroup" accessibilityLabel="Project" class="flex-row flex-wrap gap-2">
            <Each of={projects()} key={(p) => p}>
              {(p) => <Button testID={`context-project-${p()}`} size="sm" label={p()} variant={picked() === p() ? "primary" : "secondary"} selected={picked() === p()} onPress={() => project.set(p())} />}
            </Each>
          </View>
        </If>

        <Each of={KINDS} key={(k) => k.id}>
          {(k) => (
            <If when={kept(k().id).length}>
              <View testID={`context-${k().id}`} class="gap-2">
                <SectionLabel>{k().id === "idea" ? "Ideas, not agreed yet" : k().plural}</SectionLabel>
                <View class="overflow-hidden rounded-md bg-raised">
                  <Each of={kept(k().id)} key={(e) => e.id}>
                    {(e) => row(e)}
                  </Each>
                </View>
              </View>
            </If>
          )}
        </Each>

        <If when={loaded() && !entries().length && !message()}>
          <EmptyState
            testID="context-empty"
            text="Nothing here yet. When a cloud task ends, its agent can suggest decisions, plans and ideas, and the ones you keep go into every later task on that repo. You can also press Keep on any message in a task."
          />
        </If>

        <If when={over().length}>
          <View class="gap-2">
            <Button testID="context-older" size="sm" variant="ghost" class="self-start" label={older() ? "Hide older ones" : `Show ${over().length} older`} onPress={() => older.set(!older())} />
            <If when={older()}>
              <View class="overflow-hidden rounded-md bg-raised">
                <Each of={over()} key={(e) => e.id}>
                  {(e) => row(e)}
                </Each>
              </View>
            </If>
          </View>
        </If>

        <If when={home()}>
          <View testID="context-home" class="gap-2 border-t border-border pt-4">
            <Text class={homeLine(home()!).ask && home()!.state !== "none" ? "text-body text-attention" : "text-body text-muted-foreground"}>{homeLine(home()!).text}</Text>
            <ButtonRow>
              <If when={home()!.available && homeLine(home()!).ask}>
                <Button testID="context-connect" size="sm" variant="primary" label="Connect knowledge-ops" onPress={() => connecting.set(true)} />
              </If>
              <If when={home()!.state !== "none"}>
                <Button
                  testID="context-disconnect"
                  size="sm"
                  variant="ghost"
                  label="Disconnect"
                  onPress={() =>
                    void disconnectHome()
                      .then((h) => home.set(h))
                      .catch((error) => message.set(contextFailure(error)))
                  }
                />
              </If>
            </ButtonRow>
          </View>
        </If>
      </PaneBody>

      <Editor draft={draft()} onClose={() => draft.set(null)} onSaved={() => void load()} />
      {() =>
        connecting() ? (
          <Connect
            onClose={() => connecting.set(false)}
            onDone={(h) => {
              home.set(h);
              connecting.set(false);
            }}
          />
        ) : null
      }
      <Dialog open={!!retiring()} onClose={() => retiring.set(null)} title="Retire this?" testID="retire-dialog">
        <Body>{retiring()?.title ?? ""}</Body>
        <Note>New tasks no longer start with it. It stays readable under the older ones.</Note>
        <ButtonRow class="justify-end">
          <Button testID="retire-cancel" label="Cancel" onPress={() => retiring.set(null)} />
          <Button testID="retire-confirm" variant="primary" label="Retire" onPress={() => void retire(retiring()!)} />
        </ButtonRow>
      </Dialog>
    </View>
  );
}

/** Pastes a personal token from knowledge-ops. It is stored sealed and never shown again. */
function Connect(props: { onClose: () => void; onDone: (h: Home) => void }) {
  const token = signal("");
  const problem = signal("");
  const busy = signal(false);
  const save = async () => {
    busy.set(true);
    problem.set("");
    try {
      const h = await connectHome(token());
      token.set("");
      props.onDone(h);
    } catch (error) {
      problem.set(contextFailure(error));
    }
    busy.set(false);
  };
  return (
    <Panel onClose={props.onClose} title="Connect knowledge-ops" testID="connect-dialog">
      <Note>In knowledge-ops, open Settings, make a personal token and paste it here. It lasts 90 days, and what you keep is saved there as you.</Note>
      <Button testID="connect-open" size="sm" variant="ghost" class="-ml-3 self-start" label="Open knowledge-ops" onPress={() => void openUrl(KNOWLEDGE_OPS)} />
      <View class="gap-1.5">
        <Text class="text-meta font-medium text-muted-foreground">Personal token</Text>
        <Input
          testID="connect-token"
          value={token()}
          onChange={(e: { value: string }) => token.set(e.value)}
          onSubmit={() => void save()}
          accessibilityLabel="Personal token"
          autoCapitalize="none"
          placeholder="ko_mcp_…"
          class={`h-9 font-mono max-wide:h-11 ${BOX}`}
        />
        <If when={problem()}>
          <Text testID="connect-problem" class="text-meta text-destructive">
            {problem()}
          </Text>
        </If>
      </View>
      <Meta>Laelaps keeps it encrypted. No agent and no workspace ever gets it.</Meta>
      <ButtonRow class="justify-end">
        <Button testID="connect-cancel" label="Cancel" onPress={props.onClose} />
        <Button testID="connect-save" variant="primary" label="Connect" busy={busy()} disabled={busy() || !token().trim()} onPress={() => void save()} />
      </ButtonRow>
    </Panel>
  );
}

// ---- on a task ---------------------------------------------------------------------------------

/** A task's shared context: read when it opens and again each time its run ends (`round`). */
export function taskContext(threadId: string, on: () => boolean) {
  const data = signal<ThreadContext | null>(null);
  const load = async () => {
    if (!on()) return;
    try {
      data.set(await threadContext(threadId));
    } catch {
      // The task reads fine without it.
    }
  };
  return { data, load };
}

/** "This task started with …", opening the exact note the agent was given. */
export function StartedWith(props: { data: ThreadContext | null }) {
  const open = signal(false);
  return (
    <If when={props.data?.note}>
      <Button testID="task-note" size="sm" variant="ghost" class="-ml-3 self-start text-muted-foreground" label="What this task was told first" onPress={() => open.set(true)} />
      {() =>
        open() ? (
          <Panel onClose={() => open.set(false)} title="What this task was told first" testID="task-note-panel">
            <Note>{`From the context kept for ${(props.data?.projects ?? []).join(", ")}, in front of your message.`}</Note>
            <Scroll class="max-h-96 rounded-md bg-card">
              <Body testID="task-note-text" class="p-3">
                {props.data?.note ?? ""}
              </Body>
            </Scroll>
            <ButtonRow class="justify-end">
              <Button testID="task-note-open" label="Open Context" onPress={() => go({ name: "context" })} />
            </ButtonRow>
          </Panel>
        ) : null
      }
    </If>
  );
}

/** The cards under a task's last message. */
export function TaskSuggestions(props: { data: ThreadContext | null; onEdit: (draft: Draft) => void; onChanged: () => void }) {
  const waiting = () => (props.data?.entries ?? []).filter((e) => e.state === "suggested");
  return (
    <If when={waiting().length > 0}>
      <View testID="task-suggestions" class="gap-3">
        <Each of={waiting()} key={(e) => e.id}>
          {(e) => <SuggestionCard entry={e()} onEdit={props.onEdit} onChanged={props.onChanged} />}
        </Each>
      </View>
    </If>
  );
}
