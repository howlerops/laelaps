// Ideas (standard §7): every idea the group has, newest change first, with the box that starts one on
// top, and at the foot the deleted ones that can still come back. The link to it sits on the home, and
// only where the hub has ideas on.

import { cleanup, effect, platform, signal, Text, untracked, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { Button, isWide, ListRow, Meta, Note, PaneBody, PaneHeader } from "../components";
import { bindKey, sends } from "../config/ui";
import { titleFrom } from "../detours";
import { ago, createIdea, type Idea, ideaFailure, ideas, ideasError, ideasOn, keepFirst, keepNext, keepQuestion, keptNext, loadIdeas, loadMoreIdeas, moreIdeas, newKey, START_MAX, typedQuestion, whoOf } from "../ideas";
import { go, page } from "../store";
import { deletedIdeas, deleteIdeaForGood, type Gone, restoreIdea } from "../trash";
import { Trash } from "./Trash";

const LIST_MS = 10_000;
/** Where the words of the next idea are kept, beside the questions typed on each one. */
const BOX = "new";

/** The home's one line to the ideas: in the sidebar under New task, and on the phone's home. */
export function IdeasLink() {
  const here = () => ["ideas", "idea"].includes(page().name);
  return (
    <If when={ideasOn() === true}>
      <BaseButton
        testID="ideas-open"
        accessibilityLabel="Ideas"
        selected={here()}
        onPress={() => go({ name: "ideas" })}
        class={
          isWide()
            ? "mx-3 h-9 flex-row items-center gap-2 rounded-md px-3 hover:bg-accent/60 active:bg-accent selected:bg-sidebar-accent focus-visible:outline-2 focus-visible:outline-ring"
            : "min-h-11 flex-row items-center gap-2 rounded-md bg-raised px-3.5 active:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
        }
      >
        <Text class="w-3 text-center font-mono text-row text-muted-foreground">✎</Text>
        <Text class="flex-1 text-row font-medium text-foreground max-wide:text-input">Ideas</Text>
        <If when={ideas().length > 0}>
          <Text class="text-meta text-muted-foreground">{moreIdeas() === null ? String(ideas().length) : `${ideas().length}+`}</Text>
        </If>
      </BaseButton>
    </If>
  );
}

/** Starts the idea whose box has the focus, if one has: with a second box on the screen only one of the two
 * has the Send key. */
let typing: (() => void) | null = null;
export const startTyped = (): boolean => {
  typing?.();
  return typing !== null;
};

/** The box that starts an idea, here and on the home of someone who sees the focused view (IDEA-028). */
export function NewIdea(props: { focus?: boolean }) {
  // Kept while the app is open, with their key: the page may be left while they are on their way.
  const said = signal(typedQuestion(BOX));
  effect(() => keepQuestion(BOX, said()));
  const note = signal("");
  const busy = signal(false);
  // One key per idea typed: a press that is tried again never starts two.
  const kept = keptNext(BOX);
  let key = kept.key || newKey();
  let started = kept.asked;
  let alive = true;
  cleanup(() => {
    alive = false;
    if (typing === mine) typing = null;
  });
  const mine = () => void (said().trim() && start());
  const start = async () => {
    const words = said().trim();
    if (!words || busy()) return;
    if (words.length > START_MAX) {
      note.set("That's too much to start with. Start with the heart of it, then add the rest as notes.");
      return;
    }
    if (words !== started) key = newKey();
    started = words;
    keepNext(BOX, { key, asked: words });
    busy.set(true);
    note.set("");
    try {
      // The words are the page until Teumi has made one of them: nothing said is lost on the way.
      const made = await createIdea(titleFrom(words), words, key);
      await keepFirst(made.id, words);
      keepQuestion(BOX, "");
      keepNext(BOX, { key: "", asked: "" });
      void loadIdeas();
      if (!alive) return;
      said.set("");
      go({ name: "idea", id: made.id, fresh: true });
    } catch (error) {
      note.set(ideaFailure(error));
    }
    busy.set(false);
  };
  effect(() => bindKey("session.send", () => (said().trim() ? void start() : undefined), { when: "always" }));
  return (
    <View class="gap-2">
      <View
        onFocusIn={() => (typing = mine)}
        onFocusOut={() => {
          if (typing === mine) typing = null;
        }}
        class="gap-2 rounded-md bg-raised p-3.5"
      >
        <View class="flex-row">
          <Text class="w-6 pt-px font-mono text-body leading-[1.5] text-attention">❯</Text>
          <Input
            testID="idea-new"
            multiline
            autoFocus={props.focus && isWide()}
            value={said()}
            onChange={(e: { value: string }) => {
              said.set(e.value);
              note.set("");
            }}
            {...sends(() => void start())}
            placeholder="What's the idea? Say it any way you like."
            accessibilityLabel="What's the idea?"
            class="max-h-60 min-h-16 flex-1 text-body leading-[1.5] text-foreground placeholder:text-muted-foreground max-wide:text-input"
          />
        </View>
        <View class="flex-row items-center gap-2">
          <View class="flex-1" />
          <If when={platform.desktop}>
            <Text class="font-mono text-label text-muted-foreground">↩</Text>
          </If>
          <Button testID="idea-start" action="start-idea" variant="primary" size={isWide() ? "sm" : "md"} label="Start" disabled={busy() || !said().trim()} onPress={() => void start()} />
        </View>
      </View>
      <If when={note()}>
        <Meta testID="ideas-note" class="px-1">
          {note()}
        </Meta>
      </If>
      <Meta class="px-1">Teumi takes it from there: it writes the page, and asks you what it needs to know.</Meta>
    </View>
  );
}

/** Ideas as rows, the newest change first; the first `most` of them. */
/** " · 2 comments" while some are open. */
const open = (idea: Idea) => (idea.comments ? ` · ${idea.comments === 1 ? "1 comment" : `${idea.comments} comments`}` : "");

export function IdeaRows(props: { most?: number }) {
  return (
    <>
      <Each of={props.most ? ideas().slice(0, props.most) : ideas()} key={(i) => i.id}>
        {(idea) => (
          <ListRow
            action="open-idea"
            task
            testID={`idea-${idea().id}`}
            accessibilityLabel={`${idea().title}. Changed by ${whoOf(idea().by)}${open(idea())}, ${ago(idea().updated_at_ms)}`}
            row={{ title: idea().title, subtitle: `Changed by ${whoOf(idea().by)}${open(idea())}`, age: ago(idea().updated_at_ms) }}
            fields={["title", "subtitle", "age"]}
            onPress={() => go({ name: "idea", id: idea().id })}
          />
        )}
      </Each>
    </>
  );
}

export function Ideas() {
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const gone = signal<Gone[]>([]);
  const read = async () => {
    await Promise.all([
      loadIdeas(),
      deletedIdeas().then(
        (found) => void (JSON.stringify(found) !== JSON.stringify(untracked(gone)) && gone.set(found)),
        // The list above says when the hub is out of reach.
        () => {},
      ),
    ]);
  };
  void read();
  const timer = setInterval(() => void read(), LIST_MS);
  cleanup(() => clearInterval(timer));
  return (
    <View testID="ideas-page" class="flex-1">
      <PaneHeader title="Ideas" onBack={() => go({ name: "home" })} />
      <PaneBody>
        <NewIdea focus />
        <If when={ideasError()}>
          <Note testID="ideas-error">{ideasError()}</Note>
        </If>
        <View testID="ideas-list" class="px-4">
          <IdeaRows />
        </View>
        <If when={moreIdeas() !== null}>
          <Button testID="ideas-more" action="more-ideas" variant="ghost" size="sm" class="self-start" label="Show more" onPress={() => void loadMoreIdeas()} />
        </If>
        <If when={ideasOn() === true && ideas().length === 0 && !ideasError()}>
          <Note testID="ideas-empty">No ideas yet. Start one above.</Note>
        </If>
        <Trash what="idea" gone={gone()} onRestore={restoreIdea} onDelete={deleteIdeaForGood} onChanged={read} />
      </PaneBody>
    </View>
  );
}
