// The earlier wordings of an idea (standard §7): the list, one of them as it read or by what changed in
// it, and the line on the page that undoes the last change.

import { cleanup, effect, signal, Text, untracked, View } from "nsh";
import { Button, Icon, isWide, Meta, Note, PaneBody, RowButton } from "../components";
import { ago, getVersion, type Idea, ideaFailure, listVersions, nameOf, type Person, type Version, whoOf } from "../ideas";
import { type Back, goBack, undoLast, wordingBefore } from "../undo";
import { type Stretch, wordDiff } from "../wordDiff";
import { Reading } from "./Idea";

const PROSE = "text-input leading-[1.55] text-foreground";
const size = () => (isWide() ? "sm" : "md");

/** "Version 3", or what became of a wording that came second. */
export const wordingName = (v: Version) => (v.number === null ? "Set aside" : `Version ${v.number}`);
export const wordingLine = (v: Version) =>
  v.deleted ? `Deleted by ${whoOf(v.deleted.by)}, ${ago(v.deleted.at_ms)}` : `${v.number === null ? "Came second, by" : "By"} ${whoOf(v.by)}, ${ago(v.created_at_ms)}`;

/** Reads something once for as long as its part of the screen stands. */
function once<T>(read: () => Promise<T>) {
  const found = signal<T | null>(null);
  const note = signal("Loading…");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  void read().then(
    (value) => void (alive && found.set(value)),
    (error) => void (alive && note.set(ideaFailure(error))),
  );
  return { found, note, alive: () => alive };
}

export function Wordings(props: { idea: Idea; onOpen: (id: string) => void }) {
  const { found: all, note } = once(() => listVersions(props.idea.id));
  return (
    <PaneBody testID="idea-wordings-page" measure="list">
      <If when={!all()}>
        <Note>{note()}</Note>
      </If>
      <Each of={all() ?? []} key={(v) => v.id}>
        {(v) => (
          <RowButton
            action="open-wording"
            about={wordingName(v())}
            testID={`wording-${v().id}`}
            disabled={!!v().deleted}
            onPress={() => props.onOpen(v().id)}
            class="-mx-3 -my-3 min-h-11 flex-row items-center gap-3 rounded-md px-3 py-2 hover:bg-accent/60 active:bg-accent disabled:opacity-60"
          >
            <View class="flex-1 gap-0.5">
              <Text class="text-body font-medium text-foreground max-wide:text-input">{`${wordingName(v())}${v().id === props.idea.version_id ? ", the page now" : ""}`}</Text>
              <Text class="text-meta text-muted-foreground">{wordingLine(v())}</Text>
            </View>
            <If when={!v().deleted}>
              <Icon name="chevron" tone="subtle" />
            </If>
          </RowButton>
        )}
      </Each>
    </PaneBody>
  );
}

/** The words as the page shows them: without the marks a heading, a list or bold words are written with. */
export const unmarked = (body: string) =>
  body
    .replace(/^#{1,6}[ \t]+/gm, "")
    .replace(/^([ \t]*)[-*+][ \t]+(?:\[[ xX]\][ \t]+)?/gm, "$1• ")
    .replace(/\*\*(?=\S)([^*\n]+?)(?<=\S)\*\*/g, "$1");

/** What changed, as sentences: what went is struck through, what came is on green. */
export function Changes(props: { old: Pick<Version, "title" | "body">; next: Pick<Version, "title" | "body"> }) {
  const title = (): Stretch[] => wordDiff(props.old.title, props.next.title);
  const page = (): Stretch[] => wordDiff(unmarked(props.old.body ?? ""), unmarked(props.next.body ?? ""));
  const seen = (s: Stretch) => "same" in s || s.parts.some((p) => p.op !== "same" && p.text.trim());
  const spacing = () => title().length === 0 && page().length > 0 && !page().some((s) => "parts" in s && seen(s));
  return (
    <View testID="changes" class="gap-3">
      <If when={title().length > 0}>
        <Changed stretch={title()[0]} class="text-title font-semibold leading-[1.3]" />
      </If>
      <If when={title().length === 0 && page().length === 0}>
        <Note>{(props.old.body ?? "") === (props.next.body ?? "") ? "It says the same as the wording before it." : "It says the same as the wording before it. Only how it looks changed."}</Note>
      </If>
      <If when={spacing()}>
        <Note>Only the empty lines changed.</Note>
      </If>
      <If when={!spacing()}>
        <Each of={page().filter(seen)}>{(s) => <Changed stretch={s()} class="leading-[1.55]" />}</Each>
      </If>
    </View>
  );
}

export function Changed(props: { stretch: Stretch; class: string }) {
  const same = () => ("same" in props.stretch ? props.stretch.same : 0);
  const parts = () => ("parts" in props.stretch ? props.stretch.parts : []);
  /** For who hears it rather than sees it. */
  const spoken = () => parts().map((p) => (p.op === "same" ? p.text : p.op === "gone" ? ` deleted: ${p.text}. ` : ` added: ${p.text}. `)).join("");
  return (
    <>
      <If when={same() > 0}>
        <Meta>{same() === 1 ? "One paragraph unchanged" : `${same()} paragraphs unchanged`}</Meta>
      </If>
      <If when={same() === 0}>
        <Text accessibilityLabel={spoken()} class={`text-input text-foreground ${props.class}`}>
          <Each of={parts()}>
            {(p) => <Text class={p().op === "gone" ? "bg-diff-del text-muted-foreground line-through" : p().op === "new" ? "bg-diff-add" : ""}>{p().text}</Text>}
          </Each>
        </Text>
      </If>
    </>
  );
}

export function Wording(props: {
  idea: Idea;
  id: string;
  /** Opened to see what it changed, from the line on the page. */
  changes?: boolean;
  /** The person has words of their own on the page that are not saved yet. */
  writing: boolean;
  onBack: (idea: Idea) => void;
  /** Asks, and deletes this wording. */
  onDelete: () => void;
}) {
  const { found: wording, note } = once(() => getVersion(props.idea.id, props.id));
  const changed = signal(untracked(() => props.changes === true));
  const before = signal<Version | null | undefined>(undefined);
  const busy = signal(false);
  const said = signal("");
  // What it was written over is read when somebody asks for it.
  effect(() => {
    const now = wording();
    if (!changed() || !now || untracked(before) !== undefined) return;
    wordingBefore(props.idea.id, now).then(
      (found) => before.set(found),
      (error) => said.set(ideaFailure(error)),
    );
  });
  const current = () => props.id === props.idea.version_id;
  const back = async () => {
    const to = wording();
    if (!to || busy()) return;
    if (props.writing) return said.set("You are still writing on the page. Finish that first.");
    busy.set(true);
    said.set("");
    try {
      const did = await goBack(props.idea, to.id);
      if (did.state === "back") props.onBack(did.idea);
      else if (did.state === "deleted") said.set("Somebody just deleted these words for good, so the page stays as it is.");
      else said.set(`${nameOf(did.idea.by)} just saved something newer, so the page stays as it is. Read that first.`);
    } catch (error) {
      said.set(ideaFailure(error).replace(" Your words are kept on this device.", " Try again in a moment."));
    }
    busy.set(false);
  };
  return (
    <PaneBody testID="wording-page">
      <If when={!wording()}>
        <Note>{note()}</Note>
      </If>
      <If when={!!wording()}>
        <View class="gap-3">
          <Meta>{`${wordingName(wording()!)} · ${wordingLine(wording()!)}`}</Meta>
          <View class="flex-row flex-wrap items-center gap-2">
            <If when={!current()}>
              <Button testID="wording-back" action="use-wording" size={size()} label={wording()!.number === null ? "Use this wording" : "Go back to this"} disabled={busy()} onPress={() => void back()} />
            </If>
            <If when={wording()!.base > 0}>
              <Button testID="wording-changes" action="compare-wording" variant="ghost" size={size()} label={changed() ? "Show the page" : "See what changed"} onPress={() => changed.set(!changed())} />
            </If>
          </View>
          <If when={said()}>
            <Meta testID="wording-note">{said()}</Meta>
          </If>
        </View>
        <If when={!changed()}>
          <Reading testID="wording-text" text={`# ${wording()!.title}\n\n${wording()!.body ?? ""}`} />
        </If>
        <If when={changed() && !!before()}>
          <Changes old={before()!} next={wording()!} />
        </If>
        <If when={changed() && before() === null}>
          <Note class={PROSE}>The wording before it is deleted, so what changed can't be shown.</Note>
        </If>
        <If when={!props.changes}>
          <Button testID="wording-delete" action="delete-wording" variant="ghost" size={size()} class="self-start -ml-3 max-wide:-ml-4" label="Delete this wording" onPress={props.onDelete} />
        </If>
      </If>
    </PaneBody>
  );
}

/** "changed this page", or whose suggested change it was. */
const changedHow = (by: Person) => {
  if (!by.accepted) return "changed this page";
  const whose = nameOf(by.accepted);
  return by.accepted.id === by.id && !by.accepted.agent ? "put a suggested change on the page" : `accepted ${whose === "You" ? "your" : `${whose}'s`} change`;
};

/** Under the page while its newest words are Teumi's or a suggestion's, and after an undo: what changed, and a way back. */
export function LastChange(props: { idea: Idea; onOpen: (version: string) => void; onChanges: (version: string) => void; onBack: (idea: Idea) => void }) {
  /** The version an undo made, while it is what the page says. */
  const made = signal(0);
  const busy = signal(false);
  const said = signal("");
  /** The old wording, offered when somebody saved over the change since. */
  const older = signal("");
  const undone = () => made() === props.idea.version;
  const undo = async () => {
    if (busy()) return;
    busy.set(true);
    said.set("");
    older.set("");
    try {
      const { before, back } = await undoLast(props.idea);
      if (!before || back?.state === "deleted") said.set("The wording before this is deleted, so there is nothing to go back to.");
      else if (back?.state === "back") {
        made.set(back.idea.version);
        props.onBack(back.idea);
      } else if (back?.state === "newer") {
        older.set(before.id);
        said.set(`${nameOf(back.idea.by)} saved something newer since, so nothing was undone.`);
      }
    } catch (error) {
      said.set(ideaFailure(error).replace(" Your words are kept on this device.", " Try again in a moment."));
    }
    busy.set(false);
  };
  return (
    <If when={undone() || !!said() || (!!(props.idea.by.agent || props.idea.by.accepted) && props.idea.version > 1)}>
      <View testID="last-change" class="gap-1">
        <View class="flex-row flex-wrap items-center gap-x-2 gap-y-1">
          <Meta testID="last-change-line" class="max-wide:w-full">{undone() ? "Undone. The page says what it said before." : `${nameOf(props.idea.by)} ${changedHow(props.idea.by)} ${ago(props.idea.updated_at_ms)}.`}</Meta>
          {/* On a phone both under the line, their words in line with it. */}
          <View class="flex-row items-center gap-x-2 max-wide:-ml-4">
            <If when={!undone()}>
              <Button testID="last-change-open" action="see-change" variant="ghost" size={size()} label="See what changed" onPress={() => props.onChanges(props.idea.version_id)} />
            </If>
            <Button testID="last-change-undo" action="undo-change" variant="ghost" size={size()} label={undone() ? "Undo that" : "Undo"} accessibilityLabel={undone() ? "Bring the change back" : "Undo the last change"} disabled={busy()} onPress={() => void undo()} />
          </View>
        </View>
        <If when={said()}>
          <Meta testID="last-change-note">{said()}</Meta>
        </If>
        <If when={older()}>
          <Button testID="last-change-older" action="open-older" size={size()} class="self-start" label="Open the wording before it" onPress={() => props.onOpen(older())} />
        </If>
      </View>
    </If>
  );
}
