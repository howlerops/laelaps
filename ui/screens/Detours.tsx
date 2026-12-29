// Detours on an idea's page (standard §7, IDEA-037): the ones that went off from it, a box to start one,
// and on a detour itself where it came from and what becomes of it. Nothing here deletes a word.

import { cleanup, effect, signal, Text, untracked, View } from "nsh";
import { Checkbox, Input } from "nsh/base";
import { Button, isWide, Icon, Meta, Note, PaneBody, RowButton, SectionLabel, toast } from "../components";
import { bringBack, type Detour, detourFailure, type DetourState, goOff, partsOf, settleDetour, titleFrom } from "../detours";
import { ago, type Idea, keepFirst, keepQuestion, newKey, START_MAX, typedQuestion, whoOf } from "../ideas";
import { go } from "../store";
import { Reading } from "./Idea";

const size = () => (isWide() ? "sm" : "md");
/** Whether the component that calls this is still on the screen: an answer that comes late moves nobody. */
function mounted(): () => boolean {
  let here = true;
  cleanup(() => {
    here = false;
  });
  return () => here;
}

const SAYS: Record<DetourState, (d: Detour) => string> = {
  open: (d) => `Started by ${whoOf(d.by)}, changed ${ago(d.updated_at_ms)}`,
  back: (d) => `${whoOf(d.changed!.by)} brought something back ${ago(d.changed!.at_ms)}`,
  dropped: (d) => `${whoOf(d.changed!.by)} left it ${ago(d.changed!.at_ms)}`,
  own: (d) => `An idea of its own since ${ago(d.changed!.at_ms)}`,
};

export function Detours(props: { idea: string; detours: Detour[]; onDraft: () => void }) {
  // Kept while the app is open: the page may be left while they are on their way.
  const box = `detour of ${props.idea}`;
  const title = signal(typedQuestion(box));
  effect(() => keepQuestion(box, title()));
  const starting = signal(!!untracked(title));
  const busy = signal(false);
  const note = signal("");
  const finished = signal(false);
  let key = newKey();
  const here = mounted();
  const open = () => props.detours.filter((d) => d.state === "open");
  const over = () => props.detours.filter((d) => d.state !== "open");
  const start = async () => {
    const words = title().trim();
    if (!words || busy()) return;
    if (words.length > START_MAX) return note.set("That's too much to start with. Start with the heart of it.");
    busy.set(true);
    note.set("");
    try {
      const made = await goOff(props.idea, titleFrom(words), key, { said: words });
      await keepFirst(made.id, words);
      keepQuestion(box, "");
      if (here()) title.set("");
      if (here()) go({ name: "idea", id: made.id, fresh: true });
    } catch (error) {
      note.set(detourFailure(error));
    }
    busy.set(false);
  };
  const row = (detour: () => Detour) => (
    <RowButton
      action="open-detour"
      about={detour().title}
      testID={`detour-${detour().id}`}
      accessibilityLabel={`${detour().title}. ${SAYS[detour().state](detour())}`}
      onPress={() => go({ name: "idea", id: detour().id })}
      class="-mx-3 min-h-11 flex-row items-center gap-3 rounded-md px-3 py-2 hover:bg-accent/60 active:bg-accent"
    >
      <View class="flex-1 gap-0.5">
        <Text class="text-body font-medium text-foreground truncate max-wide:text-input">{detour().title}</Text>
        <Text class="text-meta text-muted-foreground truncate">{SAYS[detour().state](detour())}</Text>
      </View>
      <Icon name="chevron" tone="subtle" />
    </RowButton>
  );
  return (
    <View testID="idea-detours" class="gap-1 border-t border-border pt-5">
      <View class="flex-row items-center gap-2">
        <SectionLabel class="flex-1">{open().length > 0 ? `Detours · ${open().length}` : "Detours"}</SectionLabel>
        <If when={!starting()}>
          <Button testID="detour-start" action="start-detour" size={size()} icon="plus" label="Go off on something" onPress={() => starting.set(true)} />
        </If>
      </View>
      <If when={starting()}>
        <View class="gap-2 py-2">
          <Input
            testID="detour-title"
            autoFocus
            value={title()}
            onChange={(e: { value: string }) => {
              title.set(e.value);
              // Other words are another detour.
              key = newKey();
            }}
            onSubmit={() => void start()}
            placeholder="What about?"
            accessibilityLabel="What the detour is about"
            class="h-11 rounded-md border border-raised bg-raised px-3 text-body text-foreground placeholder:text-muted-foreground focus:border-border-strong max-wide:text-input"
          />
          <View class="flex-row items-center gap-2">
            <Button testID="detour-go" action="go-off" variant="primary" size={size()} label="Start" disabled={busy() || !title().trim()} onPress={() => void start()} />
            <Button testID="detour-not" action="stay-here" variant="ghost" size={size()} label="Cancel" onPress={() => (title.set(""), starting.set(false))} />
          </View>
        </View>
      </If>
      <If when={note()}>
        <Meta testID="detours-note">{note()}</Meta>
      </If>
      <If when={props.detours.length === 0 && !starting()}>
        <Note class="py-2">A side thought gets a page of its own here. Later you bring back any part of it, or none.</Note>
        <Button testID="detours-draft" action="draft-detours" size={size()} class="self-start" label="Draft it for me" onPress={props.onDraft} />
      </If>
      <Each of={open()} key={(d) => d.id}>
        {(d) => row(d)}
      </Each>
      <If when={over().length > 0}>
        <Button testID="detours-finished" action="finished-detours" variant="ghost" size={size()} class="self-start -ml-3 max-wide:-ml-4" label={finished() ? "Hide the finished ones" : `Finished (${over().length})`} onPress={() => finished.set(!finished())} />
      </If>
      <If when={finished()}>
        <Each of={over()} key={(d) => d.id}>
          {(d) => row(d)}
        </Each>
      </If>
    </View>
  );
}

/** At the top of a detour's page: where it went off from, and what can become of it. */
export function WentOff(props: { idea: Idea; of: Detour; writing: boolean; onBringBack: () => void; onChanged: () => void }) {
  const busy = signal(false);
  const note = signal("");
  const state = () => props.of.state;
  const settle = async (next: DetourState | "main", said: string) => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    try {
      await settleDetour(props.idea.id, next);
      toast(said);
      props.onChanged();
    } catch (error) {
      note.set(detourFailure(error));
      // It may have been done already, by somebody else or by a press whose answer was lost.
      props.onChanged();
    }
    busy.set(false);
  };
  const back = () => {
    if (props.writing) return note.set("Save what you are writing first. Then bring back any of it.");
    if (!props.idea.body?.trim()) return note.set("Nothing is written here yet, so there is nothing to bring back.");
    props.onBringBack();
  };
  const says = () => {
    if (state() === "own") return "It went off from there, and is an idea of its own now.";
    if (state() === "back") return "Some of it is on that page. You can bring back more.";
    if (state() === "dropped") return "It was left as it is. You can go on with it any time.";
    return props.of.thought ? `On “${props.of.thought.replace(/\s+/g, " ")}”` : "Nothing of it is on that page yet.";
  };
  return (
    <View testID="went-off" class="gap-2 rounded-md bg-card p-4">
      <RowButton action="open-main" testID="went-off-from" about={props.of.title} onPress={() => go({ name: "idea", id: props.of.id })} class="flex-row items-center gap-1 self-start rounded-sm">
        <Text class="text-body font-medium text-foreground max-wide:text-input">{state() === "own" ? `Linked to ${props.of.title}` : `A detour of ${props.of.title}`}</Text>
        <Icon name="chevron" tone="subtle" />
      </RowButton>
      <Meta testID="went-off-says" class="line-clamp-3">{says()}</Meta>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button testID="detour-back" action="bring-detour-back" variant="primary" size={size()} label="Bring back…" disabled={busy()} onPress={back} />
        <If when={state() !== "own"}>
          <Button testID="detour-main" action="make-main" size={size()} label="This is the real idea" disabled={busy()} onPress={() => void settle("main", "It's the main idea now")} />
          <Button testID="detour-own" action="make-own" size={size()} label="It's its own thing" disabled={busy()} onPress={() => void settle("own", "It's an idea of its own now")} />
        </If>
        <If when={state() === "open"}>
          <Button testID="detour-drop" action="drop-detour" variant="ghost" size={size()} label="Leave it" disabled={busy()} onPress={() => void settle("dropped", "Left as it is")} />
        </If>
        <If when={state() !== "open"}>
          <Button testID="detour-reopen" action="reopen-detour" variant="ghost" size={size()} label={state() === "own" ? "Make it a detour again" : "Go on with it"} disabled={busy()} onPress={() => void settle("open", "It's going on")} />
        </If>
      </View>
      <If when={note()}>
        <Meta testID="detour-note">{note()}</Meta>
      </If>
    </View>
  );
}

/** Which parts of a detour go to the page it went off from. */
export function BringBack(props: { idea: Idea; of: Detour }) {
  // What was on the page when it was opened: a change meanwhile moves nothing under the finger.
  const parts = partsOf(props.idea.body ?? "");
  const out = signal<number[]>([]);
  const busy = signal(false);
  const note = signal("");
  const here = mounted();
  const picked = () => parts.filter((_, n) => !out().includes(n));
  const some = () => picked().length > 0 && out().length > 0;
  const bring = async () => {
    if (busy() || picked().length === 0) return;
    busy.set(true);
    note.set("");
    try {
      const { id } = await bringBack(props.idea.id, picked().join("\n\n"), props.of.id);
      toast("It's on the page");
      if (here()) go({ name: "idea", id });
    } catch (error) {
      note.set(detourFailure(error));
    }
    busy.set(false);
  };
  const box = "size-5 items-center justify-center rounded-sm border border-border-strong bg-raised checked:border-foreground checked:bg-foreground";
  return (
    <View class="flex-1">
      <PaneBody testID="bring-back">
        <Meta>{`Pick what goes to the end of ${props.of.title}. This page keeps every word.`}</Meta>
        <Checkbox
          testID="part-all"
          checked={out().length === 0}
          indeterminate={some()}
          onChange={(e: { checked: boolean }) => out.set(e.checked ? [] : parts.map((_, n) => n))}
          class="min-h-11 flex-row items-center gap-3"
          indicatorClass={box}
          indicator={<Text class="text-label font-semibold text-background">{out().length === 0 ? "✓" : some() ? "–" : ""}</Text>}
        >
          <Text class="text-body font-medium text-foreground max-wide:text-input">All of it</Text>
        </Checkbox>
        <View class="gap-3">
          <Each of={parts.map((words, n) => ({ words, n }))} key={(p) => p.n}>
            {(part) => (
              <View class="flex-row items-start gap-3">
                <Checkbox
                  testID={`part-${part().n}`}
                  accessibilityLabel={part().words}
                  hitSlop={12}
                  checked={!out().includes(part().n)}
                  onChange={(e: { checked: boolean }) => out.set(e.checked ? out().filter((n) => n !== part().n) : [...out(), part().n])}
                  class="pt-1"
                  indicatorClass={box}
                  indicator={<Text class="text-label font-semibold text-background">{out().includes(part().n) ? "" : "✓"}</Text>}
                />
                <View class={out().includes(part().n) ? "flex-1 opacity-50" : "flex-1"}>
                  <Reading text={part().words} />
                </View>
              </View>
            )}
          </Each>
        </View>
      </PaneBody>
      <View class="flex-row flex-wrap items-center gap-3 border-t border-border bg-card px-4 py-3 wide:px-6">
        <Button testID="bring-back-go" action="bring-these-back" variant="primary" size={size()} label={picked().length === parts.length ? "Bring it all back" : picked().length === 1 ? "Bring back 1 part" : `Bring back ${picked().length} parts`} disabled={busy() || picked().length === 0} onPress={() => void bring()} />
        <If when={note()}>
          <Meta testID="bring-back-note" class="flex-1">{note()}</Meta>
        </If>
      </View>
    </View>
  );
}
