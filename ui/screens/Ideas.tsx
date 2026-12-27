// Ideas (standard §7): every idea the group has, newest change first, with the box that starts one on
// top, and at the foot the deleted ones that can still come back. The link to it sits on the home, and
// only where the hub has ideas on.

import { cleanup, effect, signal, Text, untracked, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { Button, isWide, ListRow, Meta, Note, PaneBody, PaneHeader } from "../components";
import { bindKey } from "../config/ui";
import { ago, createIdea, ideaFailure, ideas, ideasError, ideasOn, loadIdeas, loadMoreIdeas, moreIdeas, newKey, TITLE_MAX, whoOf } from "../ideas";
import { go, page } from "../store";
import { deletedIdeas, deleteIdeaForGood, type Gone, restoreIdea } from "../trash";
import { Trash } from "./Trash";

const LIST_MS = 10_000;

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

export function Ideas() {
  const title = signal("");
  const note = signal("");
  const busy = signal(false);
  // One key per idea typed: a press that is tried again never starts two.
  let key = newKey();
  let started = "";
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
  const start = async () => {
    const words = title().trim().replace(/\s+/g, " ");
    if (!words || busy()) return;
    if (words.length > TITLE_MAX) {
      note.set(`Keep it under ${TITLE_MAX} characters. The rest goes on its page.`);
      return;
    }
    if (words !== started) key = newKey();
    started = words;
    busy.set(true);
    note.set("");
    try {
      const made = await createIdea(words, key);
      title.set("");
      void loadIdeas();
      go({ name: "idea", id: made.id, fresh: true });
    } catch (error) {
      note.set(ideaFailure(error));
    }
    busy.set(false);
  };
  effect(() => bindKey("session.send", () => void start(), { when: "always" }));
  return (
    <View testID="ideas-page" class="flex-1">
      <PaneHeader title="Ideas" onBack={() => go({ name: "home" })} />
      <PaneBody>
        <View class="gap-2">
          <View class="flex-row items-center gap-1 rounded-md bg-raised py-2 pl-3.5 pr-2">
            <Text class="w-5 font-mono text-body text-attention">❯</Text>
            <Input
              testID="idea-title-new"
              value={title()}
              onChange={(e: { value: string }) => title.set(e.value)}
              onSubmit={() => void start()}
              placeholder="What's the idea?"
              accessibilityLabel="What's the idea?"
              class="h-9 flex-1 text-body text-foreground placeholder:text-muted-foreground max-wide:h-11 max-wide:text-input"
            />
            <Button testID="idea-start" action="start-idea" variant="primary" size={isWide() ? "sm" : "md"} label="Start" disabled={busy() || !title().trim()} onPress={() => void start()} />
          </View>
          <If when={note()}>
            <Meta testID="ideas-note" class="px-1">
              {note()}
            </Meta>
          </If>
          <Meta class="px-1">A few words are enough. Its page and its talks come after.</Meta>
        </View>
        <If when={ideasError()}>
          <Note testID="ideas-error">{ideasError()}</Note>
        </If>
        <View testID="ideas-list" class="px-4">
          <Each of={ideas()} key={(i) => i.id}>
            {(idea) => (
              <ListRow
                action="open-idea"
                task
                testID={`idea-${idea().id}`}
                accessibilityLabel={`${idea().title}. Changed by ${whoOf(idea().by)}, ${ago(idea().updated_at_ms)}`}
                row={{ title: idea().title, subtitle: `Changed by ${whoOf(idea().by)}`, age: ago(idea().updated_at_ms) }}
                fields={["title", "subtitle", "age"]}
                onPress={() => go({ name: "idea", id: idea().id })}
              />
            )}
          </Each>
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
