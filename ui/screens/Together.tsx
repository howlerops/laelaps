// The page of an idea while people write on it at once (IDEA-044, standard §7): who is here, and the box.
// What anybody types is on everybody's screen at once, and a wording is kept whenever the writing pauses.
// The text is plain, as in the old box: # makes a heading and - a list.

import { cleanup, effect, keymap, type PressEvent, signal, Text, untracked, View } from "nsh";
import { Editor, type EditorDecoration, type EditorRef, type EditorSelection } from "nsh/base";
import { Button, Field, isWide, Meta } from "../components";
import { session } from "../hub";
import { Box, positions } from "../box";
import { type Comment, suggests } from "../comments";
import { type LivePage, peopleHere, whereabouts } from "../live";
import { place } from "../places";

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

/** The words that open comments are on. */
function remarked(text: string, comments: Comment[]): EditorDecoration[] {
  return comments.flatMap((c) => {
    const at = c.state === "open" && (!c.on || suggests(c)) ? place(text, c) : "gone";
    if (typeof at === "string") return [];
    const [start, end] = positions(text, [...at]);
    return [{ range: { start, end }, class: "bg-attention-bg" }];
  });
}

/** The box that everybody writes in. */
export function Together(props: { live: LivePage; comments: Comment[]; note: string; onDone: () => void; /** Teumi writes a first draft. */ onDraft?: () => void }) {
  const live = props.live;
  const page = live.page;
  let editor: EditorRef | undefined;
  /** The box keeps its own text (box.ts): it is told what the others wrote as edits to that. */
  const box = new Box(page.text, (edits) => {
    if (!editor) return false;
    editor.edit(edits);
    ask();
    return true;
  });
  const ask = () => void editor?.value().then((text) => box.still(text), () => {});
  page.onText = (change) => box.follow(change);
  cleanup(() => {
    page.onText = null;
  });
  const selected = ({ selections }: { selections: EditorSelection[] }) => {
    const one = selections[selections.length - 1];
    if (one) page.stand([box.place(one.anchor), box.place(one.head)]);
  };
  const step = (go: () => number | null) => {
    const at = go();
    if (at === null) return;
    const [caret] = positions(page.text, [at]);
    editor?.setSelections([{ anchor: caret, head: caret }]);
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
  // What changed before the box was there.
  effect(() =>
    untracked(() => {
      box.push();
      // You write on where the page ends, until you press somewhere else.
      const [end] = positions(box.text, [box.text.length]);
      editor?.setSelections([{ anchor: end, head: end }]);
    }),
  );
  effect(() => {
    if (isWide()) untracked(() => editor?.focus());
  });
  // The Editor hears presses on its lines only. One in the room around them would leave no field in focus,
  // and what's typed next would be the app's shortcuts. Below the last line you write on at the end.
  const around = async (press: PressEvent) => {
    if (!editor) return;
    editor.focus();
    const [end] = positions(box.text, [box.text.length]);
    const [last] = await editor.rangeBounds({ start: end, end });
    if (last && press.pagePosition.y >= last.pageBounds.origin.y + last.pageBounds.size.height) editor.setSelections([{ anchor: end, head: end }]);
    // The others see where you are again: leaving the box took that away.
    selected({ selections: await editor.selections() });
  };
  // Looked for when the typing pauses: a long page with many comments is not searched with every letter.
  const remarks = signal<EditorDecoration[]>([]);
  effect(() => {
    const [text, comments] = [live.text(), props.comments];
    const soon = setTimeout(() => remarks.set(remarked(text, comments)), 300);
    cleanup(() => clearTimeout(soon));
  });
  const said = () => {
    if (props.note) return props.note;
    if (live.tooLong()) return "That was too long for one page, so it was taken back. Put some of it in notes, with Add.";
    if (!live.opened()) return "The others aren't reached yet. What you write stays on this device, and goes in by itself once they are.";
    if (live.state() !== "live") return "No connection. What you write stays on this device, and goes in once you're back.";
    return live.saved() ? "Saved." : "Everybody here sees what you type. It's saved when you're done, or pause.";
  };
  return (
    <View testID="idea-writer" class="gap-3">
      <Field testID="idea-title" label="Title" value={live.title()} onChange={(value) => page.name(value)} />
      <View class="gap-1.5">
        <Text class="text-meta font-medium text-muted-foreground">Page</Text>
        <View testID="idea-paper" class="overflow-hidden rounded-md border border-raised bg-raised p-3" accessible={false} focusable={false} onPress={(press) => void around(press).catch(() => {})}>
          <Editor
            ref={editor}
            testID="idea-text-edit"
            defaultValue={page.text}
            onChange={({ value }) => {
              const typed = box.says(value);
              if (typed) page.type(typed);
              if (box.waits) ask();
            }}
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
            decorations={[...remarks(), ...marks(live)]}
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
