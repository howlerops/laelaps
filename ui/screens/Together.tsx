// The page of an idea while people write on it at once (IDEA-044, standard §7): who is here, and the box.
// What anybody types is on everybody's screen at once, and a wording is kept whenever the writing pauses.
// The text is plain, as in the old box: # makes a heading and - a list.

import { cleanup, effect, keymap, Text, untracked, View } from "nsh";
import { Editor, type EditorDecoration, type EditorRef, type EditorSelection } from "nsh/base";
import { Button, Field, isWide, Meta } from "../components";
import { session } from "../hub";
import { type LivePage, peopleHere, whereabouts } from "../live";

/** Who else has the page open, and where they are writing. Nothing while nobody else is. */
export function Here(props: { live: LivePage }) {
  const people = () => peopleHere(props.live.others(), session()?.user?.id);
  return (
    <If when={props.live.state() === "live" && people().length > 0}>
      <View testID="here" class="flex-row flex-wrap items-center gap-x-4 gap-y-1">
        <Each of={people()} key={(p) => p.id}>
          {(p) => (
            <View testID={`here-${p().id}`} class="flex-row items-center gap-2">
              <View accessibilityElementsHidden class={`size-2 rounded-full ${p().at === null ? "bg-subtle" : "bg-link"}`} />
              <Text class="text-meta text-muted-foreground">{whereabouts(p(), props.live.text())}</Text>
            </View>
          )}
        </Each>
      </View>
    </If>
  );
}

type Position = { line: number; column: number };
/** Places in the text as lines and columns. */
export function positions(text: string, places: number[]): Position[] {
  const starts = [0];
  for (let i = text.indexOf("\n"); i >= 0; i = text.indexOf("\n", i + 1)) starts.push(i + 1);
  return places.map((place) => {
    const at = Math.max(0, Math.min(place, text.length));
    let [low, high] = [0, starts.length - 1];
    while (low < high) {
      const mid = (low + high + 1) >> 1;
      if (starts[mid] <= at) low = mid;
      else high = mid - 1;
    }
    return { line: low, column: at - starts[low] };
  });
}
/** A line and column as a place in the text. */
export function placeOf(text: string, at: Position): number {
  let start = 0;
  for (let line = 0; line < at.line; line++) {
    const next = text.indexOf("\n", start);
    if (next < 0) return text.length;
    start = next + 1;
  }
  return Math.min(start + at.column, text.length);
}

/** Where the others are: what they selected, or the word at their caret, and a mark beside the line. */
function marks(live: LivePage): EditorDecoration[] {
  const text = live.text();
  const mine = session()?.user?.id;
  return live.others().flatMap((o) => {
    if (!o.at || o.id === mine) return [];
    let [from, to] = [Math.min(...o.at), Math.max(...o.at)];
    if (from === to) while (from > 0 && /[\p{L}\p{N}]/u.test(text[from - 1])) from--;
    const [start, end] = positions(text, [from, to]);
    return [{ range: { start, end }, class: "bg-link/25", gutter: { class: "bg-link" } }];
  });
}

/** The box that everybody writes in. */
export function Together(props: { live: LivePage; note: string; onDone: () => void; /** Teumi writes a first draft. */ onDraft?: () => void }) {
  const live = props.live;
  const page = live.page;
  let editor: EditorRef | undefined;
  const selected = ({ selections }: { selections: EditorSelection[] }) => {
    const one = selections[selections.length - 1];
    if (one) page.stand([placeOf(page.text, one.anchor), placeOf(page.text, one.head)]);
  };
  const step = (go: () => number | null) => {
    const at = go();
    if (at === null) return;
    const [caret] = positions(page.text, [at]);
    // Once the box has the words.
    queueMicrotask(() => editor?.setSelections([{ anchor: caret, head: caret }]));
  };
  // The box's own Undo would take back what the others wrote, too.
  const keys: [string, () => number | null][] = [
    ["mod+z", () => page.undo()],
    ["mod+shift+z", () => page.redo()],
    ["ctrl+y", () => page.redo()],
  ];
  let bound: (() => void)[] = [];
  const bind = () => {
    if (bound.length === 0) bound = keys.map(([key, go]) => keymap.bind(key, () => step(go), { overFocused: true, repeat: true }));
  };
  const unbind = () => {
    for (const off of bound) off();
    bound = [];
  };
  cleanup(unbind);
  cleanup(() => page.stand(null));
  effect(() => {
    if (isWide()) untracked(() => editor?.focus());
  });
  const said = () => {
    if (props.note) return props.note;
    if (live.tooLong()) return "That was too long for one page, so it was taken back. Put some of it in notes, with Add.";
    if (live.state() !== "live") return "No connection. What you write stays on this device, and goes in once you're back.";
    return live.saved() ? "Saved." : "Everybody here sees what you type. It's saved when you're done, or pause.";
  };
  return (
    <View testID="idea-writer" class="gap-3">
      <Field testID="idea-title" label="Title" value={live.title()} onChange={(value) => page.name(value)} />
      <View class="gap-1.5">
        <Text class="text-meta font-medium text-muted-foreground">Page</Text>
        <View class="overflow-hidden rounded-md border border-raised bg-raised p-3">
          <Editor
            ref={editor}
            testID="idea-text-edit"
            value={live.text()}
            onChange={({ value }) => page.write(value)}
            onSelectionChange={selected}
            onFocus={bind}
            onBlur={() => {
              unbind();
              page.stand(null);
            }}
            readOnly={!live.writes()}
            language="markdown"
            softWrap
            lineNumbers={false}
            folding={false}
            indentGuides={false}
            activeLine={false}
            autoClose={false}
            scrollBeyondLastLine={false}
            minRows={12}
            fontSize={isWide() ? 14 : 16}
            lineHeight={isWide() ? 22 : 26}
            decorations={marks(live)}
            placeholder="Write it the way you'd say it. Start a line with # for a heading, or - for a list."
            accessibilityLabel="Page"
          />
        </View>
      </View>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button testID="idea-save" action="save-page" variant="primary" size={isWide() ? "md" : "lg"} label="Done" onPress={props.onDone} />
        <Button testID="idea-undo" action="undo-typing" variant="ghost" size={isWide() ? "md" : "lg"} label="Undo" onPress={() => step(() => page.undo())} />
        <If when={!!props.onDraft && !live.text().trim()}>
          <Button testID="idea-draft" action="draft-page" size={isWide() ? "md" : "lg"} label="Draft it for me" onPress={() => props.onDraft?.()} />
        </If>
        <Meta testID="idea-note" class="flex-1">
          {said()}
        </Meta>
      </View>
    </View>
  );
}
