// An idea (standard §7): its page, written in a plain box and read as a page, and under it the talks
// that were pasted in. Nothing a person types is lost: what is not saved yet is kept on the device,
// and when someone else saved first, both wordings stay and the person picks.

import { cleanup, computed, effect, openUrl, safeArea, signal, Text, untracked, View } from "nsh";
import { Button as BaseButton, Input, Menu, MenuItem, TextView, type TextViewDocument } from "nsh/base";
import { Button, ButtonRow, Dialog, Field, Icon, isWide, Meta, Note, PaneBody, PaneHeader, SectionLabel, toast } from "../components";
import { bindKey, roomForPanel } from "../config/ui";
import { ApiError } from "../hub";
import {
  addTalk,
  ago,
  bytes,
  deleteIdea,
  deleteSketch,
  deleteTalk,
  deleteVersion,
  clearThoughts,
  deleteThought,
  type Draft,
  getIdea,
  getTalk,
  getVersion,
  type Idea as IdeaRow,
  ideaFailure,
  listSketches,
  listTalks,
  listThoughts,
  listVersions,
  loadIdeas,
  nameOf,
  newKey,
  PAGE_MAX_BYTES,
  pageDrafts,
  roughWords,
  saveIdea,
  type Sketch,
  type Talk,
  TALK_MAX_BYTES,
  talkDrafts,
  type TalkDraft,
  type Thought,
  talkTitle,
  TITLE_MAX,
  type Version,
  whoOf,
} from "../ideas";
import { go } from "../store";
import { Ask, handed, sendQuestion } from "./Ask";
import { Sketches } from "./Sketches";

const POLL_MS = 5000;
/** Thoughts shown before "Show all". */
const FEW = 6;
const PROSE = "text-input leading-[1.55] text-foreground";
const EDITOR = "rounded-md border border-raised bg-raised p-4 text-input leading-[1.55] text-foreground placeholder:text-muted-foreground focus:border-border-strong";
const ITEM = "h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent max-wide:h-11";
const POPUP = "min-w-52 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]";

/** What the page shows: the idea, a talk being read or pasted, the earlier wordings, or one of them. */
type At = { name: "page" } | { name: "paste" } | { name: "talk"; id: string } | { name: "wordings" } | { name: "wording"; id: string } | { name: "ask" };
/** What a dialog asks before it deletes for good. */
type Asking = { title: string; text: string; run: () => Promise<unknown>; then: () => void };

/** Words as a page: headings, lists, links. */
export function Reading(props: { text: string; testID?: string }) {
  return (
    <View testID={props.testID}>
      <TextView
        markdown={props.text}
        selectable
        onLinkPress={(e: { url: string }) => {
          if (/^https?:\/\//.test(e.url)) void openUrl(e.url).catch(() => {});
        }}
        class={`${PROSE} gap-3`}
        classes={{
          paragraph: PROSE,
          heading: `${PROSE} font-semibold`,
          heading1: "text-title font-semibold leading-[1.3] text-foreground",
          heading2: "text-title font-semibold leading-[1.3] text-foreground",
          code: "rounded-sm bg-card px-1 font-mono text-row",
          codeBlock: "rounded-md bg-card",
          codeBlockCode: "p-3 font-mono text-row",
          listItem: PROSE,
          link: "text-link underline",
        }}
      />
    </View>
  );
}

export function Idea(props: { id: string; fresh?: boolean }) {
  const idea = signal<IdeaRow | null>(null);
  const talks = signal<Talk[]>([]);
  const gone = signal("");
  const at = signal<At>({ name: "page" });
  const asking = signal<Asking | null>(null);
  const busy = signal(false);
  const note = signal("");
  /** The page while a person writes it, over the version they had open; null while it is read. */
  const draft = signal<Draft | null>(null);
  /** What someone else saved first, while a person picks between the two wordings. */
  const theirs = signal<IdeaRow | null>(null);
  /** The words of a save that came second, as they were sent: the hub has these. */
  let aside: Draft | null = null;
  const pages = pageDrafts(props.id);
  const pastes = talkDrafts(props.id);
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const thoughts = signal<Thought[]>([]);
  const sketches = signal<Sketch[]>([]);
  const readTalks = async () => {
    const [found, split, drawn] = await Promise.all([listTalks(props.id), listThoughts(props.id), listSketches(props.id).catch(() => untracked(sketches))]);
    if (!alive) return;
    if (JSON.stringify(drawn) !== JSON.stringify(untracked(sketches))) sketches.set(drawn);
    talks.set(found);
    thoughts.set(split);
  };
  const changed = () => {
    void look();
    void readTalks().catch(() => {});
  };
  /** Hands something to the conversation, beside the page or on its own screen. */
  const hand = (what: { about: string } | { say: string } | { split: string }) => {
    handed.set({ ...what, idea: props.id });
    if (!roomForPanel()) open({ name: "ask" });
  };
  const look = async () => {
    try {
      const now = await getIdea(props.id);
      if (!alive) return;
      gone.set("");
      const had = untracked(idea);
      // The same version again changes nothing on the page: a selection and the scroll stay.
      if (!had || had.version_id !== now.version_id || had.version !== now.version) idea.set(now);
    } catch (error) {
      if (!alive) return;
      if (error instanceof ApiError && error.status === 404) gone.set(ideaFailure(error));
      else if (!untracked(idea) && !(error instanceof ApiError && error.status === 401)) gone.set("Can't reach this idea right now. Trying again.");
    }
  };
  const timer = setInterval(() => {
    void look();
    void readTalks().catch(() => {});
  }, POLL_MS);
  cleanup(() => clearInterval(timer));

  // ---- writing ----------------------------------------------------------------------------------
  const change = (next: Partial<Draft>) => {
    const now = untracked(draft);
    if (!now) return;
    const changed = { ...now, ...next };
    draft.set(changed);
    void pages.keep(changed);
  };
  const write = () => {
    const now = untracked(idea);
    if (!now) return;
    note.set("");
    draft.set({ base: now.version, title: now.title, body: now.body ?? "" });
  };
  const settle = (now: IdeaRow) => {
    idea.set(now);
    draft.set(null);
    theirs.set(null);
    void pages.keep(null);
    void loadIdeas();
  };
  const save = async () => {
    const mine = draft();
    if (!mine || busy()) return;
    const title = mine.title.trim().replace(/\s+/g, " ");
    if (!title) return note.set("Give the idea a title.");
    if (title.length > TITLE_MAX) return note.set(`Keep the title under ${TITLE_MAX} characters.`);
    if (bytes(mine.body) > PAGE_MAX_BYTES) return note.set("That's too long for one page. Put some of it in a talk.");
    busy.set(true);
    note.set("Saving…");
    try {
      const result = await saveIdea(props.id, mine.base, title, mine.body);
      if (!alive) return;
      if (result.state === "saved") {
        // Typed while it was being saved: that stays, over what was just saved.
        const later = untracked(draft);
        if (later && (later.body !== mine.body || later.title !== mine.title)) {
          idea.set(result.idea);
          const next = { ...later, base: result.idea.version };
          draft.set(next);
          await pages.keep(next);
          note.set("Saved. What you typed since isn't yet.");
        } else {
          settle(result.idea);
          note.set("");
          toast("Saved");
        }
      } else {
        aside = mine;
        theirs.set(result.theirs);
        idea.set(result.theirs);
        note.set("");
      }
    } catch (error) {
      if (alive) note.set(ideaFailure(error));
    }
    busy.set(false);
  };
  void (async () => {
    const kept = await pages.take();
    if (!alive) return;
    if (kept) {
      draft.set(kept);
      note.set("Here is what you were writing. It isn't saved yet.");
    }
    await look();
    const now = untracked(idea);
    if (!kept && props.fresh && now && !now.body) write();
    void readTalks().catch(() => {});
  })();
  const stopWriting = () => {
    draft.set(null);
    theirs.set(null);
    note.set("");
    void pages.keep(null);
  };
  /** Their words stay the page. Mine are on the hub already, but for what I typed while they were on
   * their way: that goes there too, before the box is cleared. */
  const keepTheirs = async () => {
    const mine = draft();
    if (busy()) return;
    if (mine && (!aside || mine.title !== aside.title || mine.body !== aside.body)) {
      busy.set(true);
      try {
        const title = mine.title.trim().replace(/\s+/g, " ").slice(0, TITLE_MAX) || (idea()?.title ?? "");
        await saveIdea(props.id, mine.base, title, mine.body);
      } catch (error) {
        if (alive) note.set(ideaFailure(error));
        busy.set(false);
        return;
      }
      busy.set(false);
      if (!alive) return;
    }
    stopWriting();
  };
  /** Whether closing the box would drop words the hub doesn't have. */
  const unsaved = () => {
    const mine = draft();
    const now = idea();
    return !!mine && !!now && (mine.title !== now.title || mine.body !== (now.body ?? ""));
  };
  const cancel = () => {
    if (!unsaved()) return stopWriting();
    asking.set({ title: "Drop what you wrote?", text: "It isn't saved, and it can't be brought back.", run: async () => {}, then: stopWriting });
  };
  /** Their words are the page; mine go over them. */
  const keepMine = () => {
    const newest = theirs();
    if (!newest) return;
    change({ base: newest.version });
    theirs.set(null);
    void save();
  };
  /** Back to the box with my words, now over theirs. */
  const writeOn = () => {
    const newest = theirs();
    if (newest) change({ base: newest.version });
    theirs.set(null);
  };
  effect(() => bindKey("session.send", () => void (sendQuestion() || (at().name === "paste" ? add() : draft() ? save() : undefined)), { when: "always" }));

  // ---- talks ------------------------------------------------------------------------------------
  const pasted = signal<TalkDraft>({ title: talkTitle(), body: "", key: newKey() });
  void pastes.take().then((kept) => {
    if (alive && kept) pasted.set(kept);
  });
  const typeTalk = (next: Partial<TalkDraft>) => {
    // Other words are another talk: a new key, or the hub would take it for the last one tried.
    const changed = { ...untracked(pasted), ...next, key: newKey() };
    pasted.set(changed);
    void pastes.keep(changed.body ? changed : null);
  };
  const add = async () => {
    const talk = pasted();
    if (busy()) return;
    if (!talk.body.trim()) return note.set("Paste what was said first.");
    if (bytes(talk.body) > TALK_MAX_BYTES) return note.set("That's too long for one talk. Paste it in two parts.");
    busy.set(true);
    note.set("Adding…");
    try {
      const made = await addTalk(props.id, talk.title.slice(0, TITLE_MAX), talk.body, talk.key);
      if (!alive) return;
      void readTalks().catch(() => {});
      if (untracked(pasted).key !== talk.key) {
        // Typed while it was being added: that stays in the box, as a talk of its own.
        note.set("Added. What you typed since isn't yet.");
      } else {
        // The box first: what is typed from here on is another talk.
        pasted.set({ title: talkTitle(), body: "", key: newKey() });
        void pastes.keep(null);
        note.set("");
        open({ name: "talk", id: made.id });
        toast("Added");
      }
    } catch (error) {
      if (alive) note.set(ideaFailure(error));
    }
    busy.set(false);
  };

  // ---- moving about, and deleting ---------------------------------------------------------------
  const open = (next: At) => {
    note.set("");
    at.set(next);
  };
  const back = () => {
    const here = at();
    if (here.name === "page") go({ name: "ideas" });
    else open(here.name === "wording" ? { name: "wordings" } : { name: "page" });
  };
  const forGood = async () => {
    const ask = asking();
    if (!ask || busy()) return;
    busy.set(true);
    try {
      await ask.run();
      asking.set(null);
      ask.then();
    } catch (error) {
      asking.set(null);
      note.set(ideaFailure(error));
    }
    busy.set(false);
  };
  const askIdea = () =>
    asking.set({
      title: "Delete this idea?",
      text: "Its page, every earlier wording, its talks and its sketches are deleted for everyone. This can't be undone. Conversations with Teumi about it keep what they quoted.",
      run: () => deleteIdea(props.id),
      then: () => {
        void pages.keep(null);
        void pastes.keep(null);
        void loadIdeas();
        go({ name: "ideas" });
      },
    });
  const askTalk = (talk: Pick<Talk, "id" | "title">) =>
    asking.set({
      title: `Delete “${talk.title}”?`,
      text: "Its words are deleted for everyone. This can't be undone. The idea's page stays as it is.",
      run: () => deleteTalk(props.id, talk.id),
      then: () => {
        open({ name: "page" });
        void readTalks().catch(() => {});
      },
    });

  const askThought = (thought: Thought) =>
    asking.set({
      title: "Delete this thought?",
      text: "It won't come back when the talk is split again. The talk keeps its words.",
      run: () => deleteThought(props.id, thought.id),
      then: () => void readTalks().catch(() => {}),
    });
  const askSketch = (sketch: Sketch) =>
    asking.set({
      title: `Delete “${sketch.title}”?`,
      text: "Every version of this sketch is deleted for everyone, and its link stops working. This can't be undone.",
      run: () => deleteSketch(props.id, sketch.id),
      then: () => void readTalks().catch(() => {}),
    });
  const askClear = (talk: Pick<Talk, "id" | "title">) =>
    asking.set({
      title: "Take these thoughts away?",
      text: "All the thoughts of this talk go, so that you can split it afresh. The talk keeps its words.",
      run: () => clearThoughts(props.id, talk.id),
      then: () => void readTalks().catch(() => {}),
    });
  const wordingGone = () => {
    open({ name: "wordings" });
    void look();
  };
  const shown = () => {
    const here = at();
    return "id" in here ? here.id : "";
  };
  /** The conversation is beside the page where there is room, and then never in its place. */
  const view = () => (at().name === "ask" && roomForPanel() ? "page" : at().name);
  /** How the page stands: read, being written, or two wordings to pick from. */
  const mode = computed(() => (theirs() && draft() ? "second" : draft() ? "write" : "read"));
  /** Said while a person writes over a version that is not the newest any more. */
  const newer = () => {
    const now = idea();
    const mine = draft();
    if (!now || !mine || now.version <= mine.base) return "";
    return `${nameOf(now.by)} saved this somewhere else since. Both wordings are kept when you save.`;
  };

  const heading = () => {
    const here = at();
    if (here.name === "paste") return "Paste a talk";
    if (here.name === "talk") return talks().find((t) => t.id === here.id)?.title ?? "Talk";
    if (here.name === "wordings") return "Earlier wordings";
    if (here.name === "wording") return "An earlier wording";
    if (here.name === "ask") return "Ask Teumi";
    return idea()?.title ?? (gone() ? "Idea" : "Loading…");
  };
  const under = () => {
    const here = at();
    const now = idea();
    if (here.name === "page") return now ? `Changed by ${whoOf(now.by)}, ${ago(now.updated_at_ms)}` : "";
    return now?.title ?? "";
  };
  return (
    <View testID={`idea-page-${props.id}`} class="flex-1">
      <PaneHeader
        title={heading()}
        subtitle={under()}
        onBack={back}
        actions={
          <If when={at().name === "page" && !!idea()}>
            <Menu
              placement="bottom"
              align="end"
              offset={6}
              popupClass={POPUP}
              backdropClass="bg-scrim"
              trigger={
                <View testID="idea-more" accessibilityLabel="More" class="size-7 items-center justify-center rounded-sm hover:bg-accent max-wide:size-11">
                  <Icon name="more" tone="muted-foreground" />
                </View>
              }
            >
              <MenuItem testID="idea-wordings" class={ITEM} onSelect={() => open({ name: "wordings" })}>
                <Text>Earlier wordings</Text>
              </MenuItem>
              <MenuItem testID="idea-delete" destructive class={`${ITEM} data-destructive:text-destructive`} onSelect={askIdea}>
                <Text>Delete this idea</Text>
              </MenuItem>
            </Menu>
          </If>
        }
      />
      <View class="flex-1 flex-row">
        <View class="flex-1">
          <If when={!!gone() && !idea()}>
            <PaneBody>
              <Note testID="idea-gone">{gone()}</Note>
              <If when={!!draft()}>
                <SectionLabel>What you were writing</SectionLabel>
                <Reading testID="idea-left" text={`# ${draft()?.title ?? ""}\n\n${draft()?.body ?? ""}`} />
              </If>
            </PaneBody>
          </If>
          <If when={!!idea() && view() === "paste"}>
            <Paste talk={pasted()} note={note()} busy={busy()} onType={typeTalk} onAdd={() => void add()} />
          </If>
          <If when={!!idea() && view() === "talk"}>
            <TalkText
              idea={props.id}
              id={shown()}
              thoughts={thoughts().filter((t) => t.talk_id === shown())}
              onSplit={(talk) => hand({ split: talk.id })}
              onClear={askClear}
              onDelete={askTalk}
            />
          </If>
          <If when={!!idea() && view() === "wordings"}>
            <Wordings idea={props.id} onOpen={(id) => open({ name: "wording", id })} />
          </If>
          <If when={!!idea() && view() === "wording"}>
            <Wording idea={props.id} id={shown()} ask={(a) => asking.set(a)} onDeleted={wordingGone} />
          </If>
          <If when={!!idea() && view() === "page"}>
            <PaneBody testID="idea-body">
              <If when={!!gone()}>
                <Note testID="idea-gone">{gone()}</Note>
              </If>
              <If when={mode() === "second"}>
                <Second mine={draft()!} theirs={theirs()!} busy={busy()} onMine={keepMine} note={note()} onTheirs={() => void keepTheirs()} onWrite={writeOn} />
              </If>
              <If when={mode() === "write"}>
                <Writer draft={draft()!} newer={newer()} note={note()} busy={busy()} onChange={change} onSave={() => void save()} onCancel={cancel} />
              </If>
              <If when={mode() === "read"}>
                <Page idea={idea()!} note={note()} onWrite={write} />
              </If>
              <Sketches idea={props.id} sketches={sketches()} onShow={() => hand({ say: "Show me" })} onChanged={() => void readTalks().catch(() => {})} onDelete={askSketch} />
              <Thoughts thoughts={thoughts()} onAsk={(t) => hand({ about: t.words.replace(/\s+/g, " ") })} onOpen={(t) => open({ name: "talk", id: t.talk_id })} onDelete={askThought} />
              <Talks talks={talks()} onOpen={(id) => open({ name: "talk", id })} onPaste={() => open({ name: "paste" })} />
            </PaneBody>
          </If>
          <If when={!!idea() && view() === "ask"}>
            <Ask idea={idea()!} onChanged={changed} />
          </If>
          {/* With no room beside the page, the conversation is a screen of its own, one press away. */}
          <If when={!!idea() && view() === "page" && !roomForPanel() && mode() === "read"}>
            <View class="px-3 pt-2" style={{ paddingBottom: 10 + (isWide() ? 0 : safeArea().bottom) }}>
              <BaseButton
                testID="ask-open"
                accessibilityLabel="Ask Teumi about this idea"
                onPress={() => open({ name: "ask" })}
                class="min-h-11 flex-row items-center rounded-md bg-raised px-3 active:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
              >
                <Text class="w-5 font-mono text-row text-attention max-wide:text-input">❯</Text>
                <Text class="flex-1 text-body text-muted-foreground max-wide:text-input">Ask Teumi about this idea</Text>
              </BaseButton>
            </View>
          </If>
        </View>
        <If when={!!idea() && roomForPanel()}>
          <View class="w-96 shrink-0 border-l border-border">
            <Ask idea={idea()!} onChanged={changed} />
          </View>
        </If>
      </View>
      <Dialog open={!!asking()} onClose={() => asking.set(null)} title={asking()?.title ?? ""} testID="idea-dialog">
        <Text class="text-body leading-[1.45] text-muted-foreground max-wide:text-input">{asking()?.text ?? ""}</Text>
        <ButtonRow class="justify-end">
          <Button testID="idea-dialog-no" label="Keep it" onPress={() => asking.set(null)} />
          <Button testID="idea-dialog-yes" variant="destructive" label={asking()?.title.startsWith("Drop") ? "Drop it" : asking()?.title.startsWith("Take") ? "Take them away" : "Delete"} disabled={busy()} onPress={() => void forGood()} />
        </ButtonRow>
      </Dialog>
    </View>
  );
}

/** The page as it reads. */
function Page(props: { idea: IdeaRow; note: string; onWrite: () => void }) {
  return (
    <View class="gap-4">
      <If when={!!props.idea.body?.trim()}>
        <Reading testID="idea-text" text={props.idea.body ?? ""} />
      </If>
      <If when={!props.idea.body?.trim()}>
        <Note testID="idea-blank">Nothing is written yet.</Note>
      </If>
      <If when={props.note}>
        <Meta testID="idea-note">{props.note}</Meta>
      </If>
      <Button testID="idea-write" size={isWide() ? "md" : "lg"} class="self-start" label={props.idea.body?.trim() ? "Edit the page" : "Write the page"} onPress={props.onWrite} />
    </View>
  );
}

/** The page as a person writes it. */
function Writer(props: {
  draft: Draft;
  newer: string;
  note: string;
  busy: boolean;
  onChange: (next: Partial<Draft>) => void;
  onSave: () => void;
  onCancel: () => void;
}) {
  // The boxes keep their own words: what is typed never waits for a signal to come back.
  const title = signal(props.draft.title);
  const body = signal(props.draft.body);
  return (
    <View testID="idea-writer" class="gap-3">
      <Field
        testID="idea-title"
        label="Title"
        value={title()}
        onChange={(value) => {
          title.set(value);
          props.onChange({ title: value });
        }}
      />
      <View class="gap-1.5">
        <Text class="text-meta font-medium text-muted-foreground">Page</Text>
        <Input
          testID="idea-text-edit"
          multiline
          autoFocus={isWide()}
          value={body()}
          onChange={(e: { value: string }) => {
            body.set(e.value);
            props.onChange({ body: e.value });
          }}
          placeholder="Write it the way you'd say it. Start a line with # for a heading, or - for a list."
          accessibilityLabel="Page"
          class={`${EDITOR} min-h-72`}
        />
      </View>
      <If when={props.newer}>
        <Meta testID="idea-newer" class="text-attention">
          {props.newer}
        </Meta>
      </If>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button testID="idea-save" variant="primary" size={isWide() ? "md" : "lg"} label="Save" disabled={props.busy} onPress={props.onSave} />
        <Button testID="idea-cancel" variant="ghost" size={isWide() ? "md" : "lg"} label="Cancel" onPress={props.onCancel} />
        <Meta testID="idea-note" class="flex-1">
          {props.note || "Kept on this device until you save."}
        </Meta>
      </View>
    </View>
  );
}

/** Someone else saved first: both wordings, and three ways on. */
function Second(props: { mine: Draft; theirs: IdeaRow; busy: boolean; note: string; onMine: () => void; onTheirs: () => void; onWrite: () => void }) {
  const name = () => nameOf(props.theirs.by);
  const other = () => (name() === "You" ? "the other one" : `${name()}'s`);
  return (
    <View testID="idea-second" class="gap-4">
      <View class="gap-3 rounded-md border-2 border-attention p-4">
        <View class="gap-1">
          <Text role="header" class="text-input font-semibold text-foreground">
            {`${name()} saved this first`}
          </Text>
          <Text class="text-body leading-[1.45] text-muted-foreground max-wide:text-input">Both wordings are kept, whatever you pick. Which one should the page show?</Text>
        </View>
        <View class="flex-row flex-wrap gap-2">
          <Button testID="second-mine" variant="primary" size={isWide() ? "md" : "lg"} label="Show mine" disabled={props.busy} onPress={props.onMine} />
          <Button testID="second-theirs" size={isWide() ? "md" : "lg"} label={`Show ${other()}`} disabled={props.busy} onPress={props.onTheirs} />
          <Button testID="second-write" variant="ghost" size={isWide() ? "md" : "lg"} label="Keep writing" onPress={props.onWrite} />
        </View>
        <If when={props.note}>
          <Meta testID="idea-note">{props.note}</Meta>
        </If>
      </View>
      <View class="gap-6 wide:flex-row">
        <View class="gap-2 wide:flex-1">
          <SectionLabel>Mine</SectionLabel>
          <Reading testID="second-mine-text" text={`# ${props.mine.title}\n\n${props.mine.body}`} />
        </View>
        <View class="gap-2 wide:flex-1">
          <SectionLabel>{name() === "You" ? "Saved somewhere else" : `${name()}'s`}</SectionLabel>
          <Reading testID="second-theirs-text" text={`# ${props.theirs.title}\n\n${props.theirs.body ?? ""}`} />
        </View>
      </View>
    </View>
  );
}

// ---- talks --------------------------------------------------------------------------------------

function Talks(props: { talks: Talk[]; onOpen: (id: string) => void; onPaste: () => void }) {
  return (
    <View testID="idea-talks" class="gap-1 border-t border-border pt-5">
      <View class="flex-row items-center gap-2">
        <SectionLabel class="flex-1">Talks</SectionLabel>
        <Button testID="talk-paste" size={isWide() ? "sm" : "md"} icon="plus" label="Paste a talk" onPress={props.onPaste} />
      </View>
      <If when={props.talks.length === 0}>
        <Note class="py-2">What people said about it, as text. Paste a transcript or your notes.</Note>
      </If>
      <Each of={props.talks} key={(t) => t.id}>
        {(talk) => (
          <BaseButton
            testID={`talk-${talk().id}`}
            accessibilityLabel={`${talk().title}, ${roughWords(talk().chars)}`}
            onPress={() => props.onOpen(talk().id)}
            class="-mx-3 min-h-11 flex-row items-center gap-3 rounded-md px-3 py-2 hover:bg-accent/60 active:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
          >
            <View class="flex-1 gap-0.5">
              <Text class="text-body font-medium text-foreground truncate max-wide:text-input">{talk().title}</Text>
              <Text class="text-meta text-muted-foreground truncate">{`${roughWords(talk().chars)} · added by ${whoOf(talk().by)}, ${ago(talk().created_at_ms)}`}</Text>
            </View>
            <Icon name="chevron" tone="subtle" />
          </BaseButton>
        )}
      </Each>
    </View>
  );
}

/** What was picked out of the talks, in the words it was said in. */
function Thoughts(props: { thoughts: Thought[]; onAsk: (t: Thought) => void; onOpen: (t: Thought) => void; onDelete: (t: Thought) => void }) {
  const all = signal(false);
  const few = () => (all() ? props.thoughts : props.thoughts.slice(0, FEW));
  return (
    <If when={props.thoughts.length > 0}>
      <View testID="idea-thoughts" class="gap-3 border-t border-border pt-5">
        <SectionLabel>{`Thoughts · ${props.thoughts.length}`}</SectionLabel>
        <Each of={few()} key={(t) => t.id}>
          {(thought) => (
            <View testID={`thought-${thought().id}`} class="gap-1 border-l-4 border-border pl-3">
              <Text class="text-body leading-[1.5] text-foreground max-wide:text-input">{thought().words}</Text>
              {/* Where it was said is a line of its own where the three buttons fill the width. */}
              <Meta class="wide:hidden">{`From ${thought().talk_title}`}</Meta>
              <View class="flex-row flex-wrap items-center gap-x-1 max-wide:-ml-4 max-wide:gap-x-0">
                <Meta class="mr-1 max-wide:hidden">{`From ${thought().talk_title}`}</Meta>
                <Button testID={`thought-ask-${thought().id}`} variant="ghost" size={isWide() ? "sm" : "md"} label="Ask about it" onPress={() => props.onAsk(thought())} />
                <Button testID={`thought-open-${thought().id}`} variant="ghost" size={isWide() ? "sm" : "md"} label="Open the talk" onPress={() => props.onOpen(thought())} />
                <Button testID={`thought-delete-${thought().id}`} variant="ghost" size={isWide() ? "sm" : "md"} label="Delete" onPress={() => props.onDelete(thought())} />
              </View>
            </View>
          )}
        </Each>
        <If when={props.thoughts.length > FEW}>
          <Button testID="thoughts-all" variant="ghost" size="sm" class="self-start" label={all() ? "Show fewer" : `Show all ${props.thoughts.length}`} onPress={() => all.set(!all())} />
        </If>
      </View>
    </If>
  );
}

function Paste(props: { talk: TalkDraft; note: string; busy: boolean; onType: (next: Partial<TalkDraft>) => void; onAdd: () => void }) {
  return (
    <PaneBody testID="talk-form">
      <Field testID="talk-title" label="What was it?" value={props.talk.title} onChange={(value) => props.onType({ title: value })} />
      <View class="gap-1.5">
        <Text class="text-meta font-medium text-muted-foreground">What was said</Text>
        <Input
          testID="talk-text"
          multiline
          value={props.talk.body}
          onChange={(e: { value: string }) => props.onType({ body: e.value })}
          placeholder="Paste it here, just as it was said."
          accessibilityLabel="What was said"
          class={`${EDITOR} h-80`}
        />
      </View>
      <View class="flex-row items-center gap-3">
        <Button testID="talk-add" variant="primary" size={isWide() ? "md" : "lg"} label="Add it" disabled={props.busy} onPress={props.onAdd} />
        <Meta testID="idea-note" class="flex-1">
          {props.note || (props.talk.body.trim() ? roughWords(props.talk.body.length) : "It's kept word for word.")}
        </Meta>
      </View>
    </PaneBody>
  );
}

/** What was said, line by line and as it is: a talk is nobody's Markdown. */
const spoken = (text: string): TextViewDocument => ({
  blocks: text
    .split(/\r?\n/)
    .filter((line) => line.trim())
    .map((line) => ({ type: "paragraph", content: [{ type: "text", text: line }] })),
});

function TalkText(props: {
  idea: string;
  id: string;
  thoughts: Thought[];
  onSplit: (talk: Talk) => void;
  onClear: (talk: Talk) => void;
  onDelete: (talk: Talk) => void;
}) {
  const talk = signal<Talk | null>(null);
  const note = signal("Loading…");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  void getTalk(props.idea, props.id).then(
    (found) => {
      if (alive) talk.set(found);
    },
    (error) => {
      if (alive) note.set(error instanceof ApiError && error.status === 404 ? "This talk is gone. Someone deleted it." : "Can't reach this talk right now. Go back and open it again.");
    },
  );
  return (
    <PaneBody testID="talk-page">
      <If when={!talk()}>
        <Note testID="talk-note">{note()}</Note>
      </If>
      <If when={!!talk()}>
        <Meta>{`${roughWords(talk()!.chars)} · added by ${whoOf(talk()!.by)}, ${ago(talk()!.created_at_ms)}`}</Meta>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button testID="talk-split" size={isWide() ? "sm" : "md"} label={props.thoughts.length > 0 ? "Look for more thoughts" : "Split into thoughts"} onPress={() => props.onSplit(talk()!)} />
          <If when={props.thoughts.length > 0}>
            <Meta testID="talk-split-count">{props.thoughts.length === 1 ? "1 thought so far" : `${props.thoughts.length} thoughts so far`}</Meta>
            <Button testID="talk-clear" variant="ghost" size={isWide() ? "sm" : "md"} class="max-wide:-ml-4" label="Start afresh" onPress={() => props.onClear(talk()!)} />
          </If>
        </View>
        <View testID="talk-words">
          <TextView document={spoken(talk()!.body ?? "")} selectable class={`${PROSE} gap-3`} classes={{ paragraph: PROSE }} />
        </View>
        <Button testID="talk-delete" variant="ghost" size={isWide() ? "sm" : "md"} class="self-start -ml-3 max-wide:-ml-4" label="Delete this talk" onPress={() => props.onDelete(talk()!)} />
      </If>
    </PaneBody>
  );
}

// ---- earlier wordings ---------------------------------------------------------------------------

/** "Version 3", or what became of a wording that came second. */
const wordingName = (v: Version) => (v.number === null ? "Set aside" : `Version ${v.number}`);
const wordingLine = (v: Version) =>
  v.deleted ? `Deleted by ${whoOf(v.deleted.by)}, ${ago(v.deleted.at_ms)}` : `${v.number === null ? "Came second, by" : "By"} ${whoOf(v.by)}, ${ago(v.created_at_ms)}`;

function Wordings(props: { idea: string; onOpen: (id: string) => void }) {
  const all = signal<Version[] | null>(null);
  const note = signal("Loading…");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  void listVersions(props.idea).then(
    (found) => {
      if (alive) all.set(found);
    },
    (error) => {
      if (alive) note.set(ideaFailure(error));
    },
  );
  return (
    <PaneBody testID="idea-wordings-page" measure="list">
      <If when={!all()}>
        <Note>{note()}</Note>
      </If>
      <Each of={all() ?? []} key={(v) => v.id}>
        {(v) => (
          <BaseButton
            testID={`wording-${v().id}`}
            disabled={!!v().deleted}
            onPress={() => props.onOpen(v().id)}
            class="-mx-3 -my-3 min-h-11 flex-row items-center gap-3 rounded-md px-3 py-2 hover:bg-accent/60 active:bg-accent disabled:opacity-60 focus-visible:outline-2 focus-visible:outline-ring"
          >
            <View class="flex-1 gap-0.5">
              <Text class="text-body font-medium text-foreground max-wide:text-input">{wordingName(v())}</Text>
              <Text class="text-meta text-muted-foreground">{wordingLine(v())}</Text>
            </View>
            <If when={!v().deleted}>
              <Icon name="chevron" tone="subtle" />
            </If>
          </BaseButton>
        )}
      </Each>
    </PaneBody>
  );
}

function Wording(props: { idea: string; id: string; ask: (a: Asking) => void; onDeleted: () => void }) {
  const wording = signal<Version | null>(null);
  const note = signal("Loading…");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  void getVersion(props.idea, props.id).then(
    (found) => {
      if (alive) wording.set(found);
    },
    (error) => {
      if (alive) note.set(ideaFailure(error));
    },
  );
  const ask = () =>
    props.ask({
      title: "Delete this wording?",
      text: "Its words are deleted for everyone. This can't be undone. The other wordings stay.",
      run: async () => {
        await deleteVersion(props.idea, props.id);
      },
      then: props.onDeleted,
    });
  return (
    <PaneBody testID="wording-page">
      <If when={!wording()}>
        <Note>{note()}</Note>
      </If>
      <If when={!!wording()}>
        <Meta>{`${wordingName(wording()!)} · ${wordingLine(wording()!)}`}</Meta>
        <Reading testID="wording-text" text={`# ${wording()!.title}\n\n${wording()!.body ?? ""}`} />
        <Button testID="wording-delete" variant="ghost" size={isWide() ? "sm" : "md"} class="self-start -ml-3 max-wide:-ml-4" label="Delete this wording" onPress={ask} />
      </If>
    </PaneBody>
  );
}
