// An idea (standard §7): its page, written in a plain box and read as a page, and under it the talks
// that were pasted in. Nothing a person types is lost: what is not saved yet is kept on the device,
// and when someone else saved first, both wordings stay and the person picks.

import { cleanup, computed, effect, openUrl, safeArea, signal, Text, type JSX, untracked, View } from "nsh";
import { Input, Menu, MenuItem, TextView } from "nsh/base";
import { Button, ButtonRow, Dialog, Field, Icon, isWide, Meta, Note, Offer, PaneBody, PaneHeader, RowButton, SectionLabel, toast } from "../components";
import { bindKey, focused, roomForPanel } from "../config/ui";
import { ApiError } from "../hub";
import {
  addTalk,
  ago,
  askState,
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
  goingNow,
  type Idea as IdeaRow,
  ideaFailure,
  listSketches,
  listTalks,
  listThoughts,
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
  typedQuestion,
  whoOf,
} from "../ideas";
import { backFromIdea, type Detours as DetoursOf, detourFailure, goOff, ideaOfLink, listDetours, NONE, titleFrom } from "../detours";
import { livePage } from "../live";
import { stopHearing } from "../moments";
import { type Build, listBuilds } from "../builds";
import { go, isAdmin, mayWrite } from "../store";
import { uploadsOf } from "../ideaFiles";
import { type Next, nextOf, type Step } from "../next";
import { deleteComment } from "../comments";
import { AddTo } from "./AddTo";
import { Ask, type Hand, handed, sendQuestion } from "./Ask";
import { commentsOf, pageComments, sendComment } from "./Comments";
import { asideBox, BringBack, Detours, WentOff } from "./Detours";
import { IdeaFiles } from "./IdeaFiles";
import { HearNote, HearThought, talkWords } from "./Moments";
import { NextStep } from "./NextStep";
import { RecordBar } from "./Recorder";
import { recordings, Recordings } from "./Recordings";
import { Sketches } from "./Sketches";
import { build, Builds } from "./Build";
import { Landing, TalkButton } from "./Talk";
import { Here, Together } from "./Together";
import { Underway } from "./Underway";
import { LastChange, Wording, Wordings } from "./Wordings";

const POLL_MS = 5000;
/** Thoughts shown before "Show all". */
const FEW = 6;
const PROSE = "text-input leading-[1.55] text-foreground";
const EDITOR = "rounded-md border border-raised bg-raised p-4 text-input leading-[1.55] text-foreground placeholder:text-muted-foreground focus:border-border-strong";
const ITEM = "h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent max-wide:h-11";
const POPUP = "min-w-52 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]";

/** What the page shows: the idea, a talk being read or pasted, the earlier wordings, one of them, or what of a detour goes back. */
type At = { name: "page" } | { name: "paste" } | { name: "talk"; id: string } | { name: "wordings" } | { name: "wording"; id: string; changes?: true } | { name: "back" } | { name: "ask" };
/** What a dialog asks before it deletes for good. */
type Asking = { title: string; text: string; run: () => Promise<unknown>; then: () => void };

/** How a page looks. */
export const LOOK = {
  class: `${PROSE} gap-3`,
  classes: {
    paragraph: PROSE,
    heading: `${PROSE} font-semibold`,
    heading1: "text-title font-semibold leading-[1.3] text-foreground",
    heading2: "text-title font-semibold leading-[1.3] text-foreground",
    code: "rounded-sm bg-card px-1 font-mono text-row",
    codeBlock: "rounded-md bg-card",
    codeBlockCode: "p-3 font-mono text-row",
    listItem: PROSE,
    link: "text-link underline",
  },
};
/** A link on a page: another idea opens here, anything else in the browser. */
export const openLink = (url: string) => {
  const idea = ideaOfLink(url);
  if (idea) go({ name: "idea", id: idea });
  else if (/^https?:\/\//.test(url)) void openUrl(url).catch(() => {});
};

/** Words as a page: headings, lists, links. */
export function Reading(props: { text: string; testID?: string }) {
  return (
    <View testID={props.testID}>
      <TextView
        markdown={props.text}
        // A line a person ended in the box ends here too.
        options={{ preserveLineBreaks: true }}
        selectable
        onLinkPress={(e: { url: string }) => openLink(e.url)}
        class={LOOK.class}
        classes={LOOK.classes}
      />
    </View>
  );
}

export function Idea(props: { id: string; fresh?: boolean; ask?: boolean }) {
  const idea = signal<IdeaRow | null>(null);
  const talks = signal<Talk[]>([]);
  const gone = signal("");
  const at = signal<At>({ name: (props.ask || props.fresh) && !roomForPanel() ? "ask" : "page" });
  /** Just started: the conversation is the whole screen until there is a page to look at beside it. */
  const talking = signal(!!props.fresh);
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
  /** The page with everybody on it (IDEA-044). Where there is no room for it, one person writes at a time. */
  const live = livePage(props.id);
  const inRoom = () => live.state() === "live";
  /** Writing on the page that everybody sees, not on a draft of my own. */
  const writing = signal(false);
  /** The idea as everybody sees it: what is being typed, too. */
  const reads = (): IdeaRow | null => {
    const now = idea();
    return now && live.state() !== "off" && live.ready() ? { ...now, title: live.title() || now.title, body: live.text() } : now;
  };
  const pastes = talkDrafts(props.id);
  let alive = true;
  cleanup(() => {
    alive = false;
  });

  const thoughts = signal<Thought[]>([]);
  const sketches = signal<Sketch[]>([]);
  const builds = signal<Build[]>([]);
  const detours = signal<DetoursOf>(NONE);
  const { comments, known: commentsKnown, read: readComments } = commentsOf(props.id);
  const readTalks = async () => {
    void readComments().catch(() => {});
    const [found, split, drawn, off, built] = await Promise.all([
      listTalks(props.id),
      listThoughts(props.id),
      listSketches(props.id).catch(() => untracked(sketches)),
      listDetours(props.id).catch(() => untracked(detours)),
      listBuilds(props.id).catch(() => untracked(builds)),
    ]);
    if (!alive) return;
    if (JSON.stringify(off) !== JSON.stringify(untracked(detours))) detours.set(off);
    if (JSON.stringify(drawn) !== JSON.stringify(untracked(sketches))) sketches.set(drawn);
    if (JSON.stringify(built) !== JSON.stringify(untracked(builds))) builds.set(built);
    talks.set(found);
    if (JSON.stringify(split) !== JSON.stringify(untracked(thoughts))) thoughts.set(split);
  };
  /** Over once the page itself is read. */
  const changed = () => {
    void readTalks().catch(() => {});
    return look();
  };
  /** Somebody is starting a side thought, or left one half typed. */
  const beside = signal(!!typedQuestion(asideBox(props.id)));
  /** The talks were read, or can't be: before that nobody knows what comes next. */
  const looked = signal(false);
  /** What Teumi offers next, from what is on the page. */
  const next = (): Next | null => (!looked() ? null : nextOf({ body: reads()?.body ?? "", talks: talks(), thoughts: thoughts().length, sketches: sketches().length, detours: detours().detours.length, builds: isAdmin() ? builds().length : null }));
  /** Teumi and this person have a conversation about it: on a phone the page then leads back to that. */
  const begun = signal<boolean | null>(null);
  effect(() => {
    if (at().name !== "page" || roomForPanel()) return;
    void askState(props.id).then((now) => alive && begun.set(!!now.thread_id || !!goingNow(props.id)), () => alive && begun() === null && begun.set(!!goingNow(props.id)));
  });
  /** A file is held over the page. */
  const over = signal(false);
  /** Hands something to the conversation, beside the page or on its own screen. */
  const hand = (what: Step["hand"]) => {
    if ("build" in what) return void build(props.id);
    handed.set({ ...what, idea: props.id });
    if (!roomForPanel()) open({ name: "ask" });
  };
  /** The words of what somebody said are here: they go to Teumi as they are. */
  const said = (talk: string) => {
    void readTalks().catch(() => {});
    hand({ talk });
  };
  const look = async () => {
    try {
      const now = await getIdea(props.id);
      if (!alive) return;
      gone.set("");
      const had = untracked(idea);
      // The same version again changes nothing on the page: a selection and the scroll stay.
      if (!had || had.version_id !== now.version_id || had.version !== now.version) idea.set(now);
      if (now.version > 1) talking.set(false);
      // Saved past the room, by an agent or an older window: the room takes it in.
      if (untracked(inRoom) && now.version !== live.page.version) live.page.look();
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

  // What the room saved, the idea says: its version, and who wrote it.
  effect(() => {
    const version = live.version();
    if (live.page.ready && version !== untracked(idea)?.version) untracked(() => void look());
  });

  // Until the room is heard, the page is the idea: whoever writes is in the box that the others will see.
  effect(() => {
    const now = idea();
    if (now) untracked(() => live.seed({ version: now.version, title: now.title, body: now.body ?? "" }, mayWrite()));
  });
  // No room here after all, or no idea any more: what was typed goes on in the box of this window's own.
  effect(() => {
    if (live.state() !== "off" || !(untracked(writing) || untracked(live.pending)) || untracked(draft)) return;
    untracked(() => {
      writing.set(false);
      draft.set({ base: live.page.version, title: live.page.title, body: live.page.text });
      void pages.keep(untracked(draft));
    });
  });

  // ---- writing ----------------------------------------------------------------------------------
  /** On a phone the page says it itself, until there is a conversation. */
  const phoneNext = () => (!roomForPanel() && begun() === false ? next() : null);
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
    talking.set(false);
    note.set("");
    if (live.state() !== "off" && live.page.ready) return live.page.writes ? writing.set(true) : note.set("You can read this page, not change it.");
    draft.set({ base: now.version, title: now.title, body: now.body ?? "" });
  };
  const settle = (now: IdeaRow) => {
    idea.set(now);
    draft.set(null);
    theirs.set(null);
    void pages.keep(null);
    void loadIdeas();
  };
  /** Done writing with the others: it is a version now. */
  const done = async () => {
    if (!live.page.opened && live.page.pending) return doneAlone();
    live.page.save();
    writing.set(false);
    void loadIdeas();
  };
  /** The room was never heard, so the page is saved without it. What somebody else saved meanwhile goes in
   * beside what I wrote, as the room does it. */
  const doneAlone = async () => {
    if (busy()) return;
    busy.set(true);
    note.set("Saving…");
    try {
      await live.past(async () => {
        for (let tries = 0; tries < 4; tries++) {
          const [title, body] = [live.page.title, live.page.text];
          const named = title.trim().replace(/\s+/g, " ");
          const no = wontSave(named, body);
          if (no) return note.set(no);
          const result = await saveIdea(props.id, live.page.version, named, body);
          if (!alive) return;
          if (result.state === "second") {
            live.seed({ version: result.theirs.version, title: result.theirs.title, body: result.theirs.body ?? "" }, true);
            continue;
          }
          live.page.landed(result.idea.version, title, body);
          idea.set(result.idea);
          note.set("");
          if (!live.page.pending) {
            writing.set(false);
            toast("Saved");
          }
          void loadIdeas();
          return;
        }
        note.set("Others are saving this page right now. Press Done again in a moment.");
      });
    } catch (error) {
      if (alive) note.set(ideaFailure(error));
    }
    busy.set(false);
  };
  /** Why the page can't be saved like this, or "". */
  const wontSave = (title: string, body: string) =>
    !title ? "Give the idea a title." : title.length > TITLE_MAX ? `Keep the title under ${TITLE_MAX} characters.` : bytes(body) > PAGE_MAX_BYTES ? "That's too long for one page. Put some of it in notes, with Add." : "";
  const save = async () => {
    const mine = draft();
    if (!mine || busy()) return;
    const title = mine.title.trim().replace(/\s+/g, " ");
    const no = wontSave(title, mine.body);
    if (no) return note.set(no);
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
  /** Whether the page may have a room; a slow line isn't waited for with words in hand. */
  const settled = () =>
    new Promise<boolean>((tell) => {
      const until = Date.now() + 1500;
      const ask = () => {
        const now = untracked(live.state);
        if (now !== "connecting" || !alive || Date.now() > until) tell(now !== "off");
        else setTimeout(ask, 50);
      };
      ask();
    });
  void (async () => {
    const kept = await pages.take();
    if (!alive) return;
    if (kept) {
      talking.set(false);
      // With a room, what was left goes in beside what the others wrote since.
      const room = await settled();
      if (!live.page.ready) await look();
      if (!alive) return;
      if (room && live.page.ready && live.page.writes && (await live.putInOver(kept.base, kept.body).catch(() => false))) {
        void pages.keep(null);
        writing.set(true);
        note.set("Here is what you were writing. It's on the page now.");
      } else {
        draft.set(kept);
        note.set("Here is what you were writing. It isn't saved yet.");
      }
    }
    await look();
    void readTalks().catch(() => {}).then(() => alive && looked.set(true));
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
  effect(() => bindKey("session.send", () => void (sendQuestion() || sendComment() || (at().name === "paste" ? add() : writing() ? done() : draft() ? save() : undefined)), { when: "always" }));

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
    if (!talk.body.trim()) return note.set("Paste something first.");
    if (bytes(talk.body) > TALK_MAX_BYTES) return note.set("That's too long for one go. Paste it in two parts.");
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
    if (here.name === "page") go(untracked(backFromIdea));
    else open(here.name === "wording" && !here.changes ? { name: "wordings" } : { name: "page" });
  };
  // A detour is on the page of its idea, so that is where back goes.
  effect(() => {
    const main = detours().of;
    backFromIdea.set(main && main.state !== "own" ? { name: "idea", id: main.id } : { name: "ideas" });
    if (main || untracked(at).name !== "back") return;
    untracked(() => {
      open({ name: "page" });
      note.set("This isn't a side thought any more. Somebody just changed that.");
    });
  });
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
      text: "It goes for everyone, with its earlier wordings, notes, recordings, files and sketches, and links to those stop. For 30 days you can bring it back, under Recently deleted on the ideas page. Conversations with Teumi about it keep what they quoted.",
      run: () => deleteIdea(props.id),
      // What is not saved yet stays on this device, for when the idea is brought back.
      then: () => {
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
      text: "It won't come back when Teumi looks again. The notes keep their words.",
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
  /** The comments on the page, and what is being said there. */
  const remarks = pageComments({
    idea: props.id,
    text: () => reads()?.body ?? "",
    comments,
    known: commentsKnown,
    onChanged: readComments,
    onPage: (now) => undone(now),
    hand,
    onDelete: (c) =>
      asking.set({
        title: c.change === null ? "Delete this comment?" : "Delete this suggestion?",
        text: "It goes for everyone, with its answers. This can't be undone. The page stays as it is.",
        run: () => deleteComment(props.id, c.id),
        then: () => void readComments().catch(() => {}),
      }),
  });
  const askClear = (talk: Pick<Talk, "id" | "title">) =>
    asking.set({
      title: "Take these thoughts away?",
      text: "All that was picked out of these notes goes, so that Teumi can start afresh. The notes keep their words.",
      run: () => clearThoughts(props.id, talk.id),
      then: () => void readTalks().catch(() => {}),
    });
  const askWording = (id: string) =>
    asking.set({
      title: "Delete this wording?",
      text: "Its words are deleted for everyone. This can't be undone. The other wordings stay, and so does what comments quote of it.",
      run: () => deleteVersion(props.id, id),
      then: () => {
        open({ name: "wordings" });
        void look();
      },
    });
  /** An old wording is the page again. Somebody may have begun to write while it was on its way: those
   * words stay, and saving them asks which wording to keep. */
  const undone = (now: IdeaRow) => {
    if (!untracked(draft)) return settle(now);
    idea.set(now);
    void loadIdeas();
  };
  const wentBack = (now: IdeaRow) => {
    undone(now);
    open({ name: "page" });
    note.set("The page is back to those words. What it said until now is under Earlier wordings.");
  };
  /** A thought becomes a page of its own, which starts with its words. */
  let offKey = { thought: "", key: "" };
  const goOffOn = async (t: Thought) => {
    if (busy()) return;
    if (offKey.thought !== t.id) offKey = { thought: t.id, key: newKey() };
    busy.set(true);
    try {
      const made = await goOff(props.id, titleFrom(t.words), offKey.key, { thought: t.id, words: t.words });
      if (alive) go({ name: "idea", id: made.id });
    } catch (error) {
      toast(detourFailure(error));
    }
    busy.set(false);
  };
  const startAside = () => {
    talking.set(false);
    // Open already, it opens again: its box takes the focus, and comes into sight with it.
    beside.set(false);
    queueMicrotask(() => alive && beside.set(true));
  };
  const shown = () => {
    const here = at();
    return "id" in here ? here.id : "";
  };
  const seesChanges = () => {
    const here = at();
    return here.name === "wording" && here.changes === true;
  };
  /** The conversation is beside the page where there is room, and then never in its place. */
  const view = () => (at().name === "ask" && roomForPanel() ? "page" : at().name);
  /** A started idea with nothing but its first words: the conversation has the screen. */
  const alone = () => talking() && roomForPanel() && !gone() && at().name === "page";
  // With room beside the page the conversation is there, not in its place.
  effect(() => void (at().name === "ask" && roomForPanel() && at.set({ name: "page" })));
  /** How the page stands: read, being written, or two wordings to pick from. */
  const mode = computed(() => (theirs() && draft() ? "second" : draft() ? "write" : writing() ? "together" : "read"));
  /** Said where the page is read, while what I wrote on it is on this device alone. */
  const waits = () => (live.state() === "connecting" && live.pending() ? "No connection. What you wrote stays on this device, and goes in once you're back." : "");
  /** Said while a person writes over a version that is not the newest any more. */
  const newer = () => {
    const now = idea();
    const mine = draft();
    if (!now || !mine || now.version <= mine.base) return "";
    return `${nameOf(now.by)} saved this somewhere else since. Both wordings are kept when you save.`;
  };

  const heading = () => {
    const here = at();
    if (here.name === "paste") return "Paste notes or a transcript";
    if (here.name === "talk") return talks().find((t) => t.id === here.id)?.title ?? "Notes";
    if (here.name === "wordings") return "Earlier wordings";
    if (here.name === "wording") return here.changes ? "What changed" : "An earlier wording";
    if (here.name === "back") return "Bring back";
    if (here.name === "ask") return "Ask Teumi";
    return reads()?.title ?? (gone() ? "Idea" : "Loading…");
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
          <>
          <If when={at().name === "ask" && !roomForPanel() && !!idea()}>
            <Button testID="ask-page" action="see-page" size="sm" variant="secondary" label="The page" onPress={() => open({ name: "page" })} />
          </If>
          <If when={at().name === "page" && !!idea()}>
            <AddTo id={props.id} onNotes={() => open({ name: "paste" })} onAside={startAside} onFile={() => talking.set(false)} />
            <Offer action="earlier-wordings" run={() => open({ name: "wordings" })} />
            <Offer action="delete-idea" run={askIdea} />
            <If when={talking() && roomForPanel()}>
              <Button testID="idea-page-show" action="see-page" size="sm" variant="secondary" label="The page" onPress={() => talking.set(false)} />
            </If>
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
          </>
        }
      />
      <RecordBar id={props.id} />
      <Underway id={props.id} />
      <Landing id={props.id} onSaid={said} />
      <View class="flex-1 flex-row">
        {/* The conversation leads, and the page stands beside it as it grows. */}
        <If when={!!idea() && roomForPanel()}>
          <View class="flex-1">
            <View class="w-full max-w-[720px] flex-1 self-center">
              <Ask idea={idea()!} near={detours()} next={next()} onChanged={changed} />
            </View>
          </View>
        </If>
        <If when={!alone()}>
        <View
          testID="idea-side"
          class={`flex-1 ${!!idea() && roomForPanel() ? "border-l border-border" : ""} ${over() ? "bg-raised" : ""}`}
          onFileDragEnter={() => over.set(true)}
          onFileDragLeave={() => over.set(false)}
          onFileDrop={(e) => {
            over.set(false);
            const sending = uploadsOf(props.id);
            sending.unpicked.set("");
            if (e.files.length > 0) void sending.add(e.files);
            else if (e.uris.length > 0) sending.unpicked.set("Use Add for that here.");
          }}
        >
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
              onKept={(kept) => thoughts.set([...thoughts().filter((t) => t.id !== kept.id), kept])}
            />
          </If>
          <If when={!!idea() && view() === "wordings"}>
            <Wordings idea={idea()!} onOpen={(id) => open({ name: "wording", id })} />
          </If>
          <If when={!!idea() && view() === "wording"}>
            <Wording idea={idea()!} id={shown()} changes={seesChanges()} writing={!!draft() || writing()} onBack={wentBack} onDelete={() => askWording(shown())} />
          </If>
          <If when={!!idea() && view() === "back" && !!detours().of}>
            <BringBack idea={untracked(idea)!} of={detours().of!} />
          </If>
          <If when={!!idea() && view() === "page"}>
            <PaneBody testID="idea-body">
              <If when={!!gone()}>
                <Note testID="idea-gone">{gone()}</Note>
              </If>
              <If when={!!detours().of}>
                <WentOff idea={idea()!} of={detours().of!} writing={!!draft() || writing()} onBringBack={() => open({ name: "back" })} onChanged={changed} />
              </If>
              <Here live={live} />
              <If when={mode() === "together"}>
                <Together live={live} comments={comments()} note={note()} onDone={() => void done()} onDraft={() => hand({ say: "Draft the page for me", start: true })} />
              </If>
              <If when={mode() === "second"}>
                <Second mine={draft()!} theirs={theirs()!} busy={busy()} onMine={keepMine} note={note()} onTheirs={() => void keepTheirs()} onWrite={writeOn} />
              </If>
              <If when={mode() === "write"}>
                <Writer draft={draft()!} newer={newer()} note={note()} busy={busy()} onChange={change} onSave={() => void save()} onCancel={cancel} />
              </If>
              <If when={mode() === "read"}>
                <LastChange idea={idea()!} onOpen={(id) => open({ name: "wording", id })} onChanges={(id) => open({ name: "wording", id, changes: true })} onBack={undone} />
                <Page idea={reads()!} words={remarks.words} note={note() || waits()} onWrite={write} onComment={mayWrite() ? remarks.begin : undefined} onShow={sketches().length === 0 && looked() && !phoneNext()?.steps.some((s) => s.id === "show-me") ? () => hand({ say: "Show me" }) : undefined} />
                {/* Beside the page the conversation says this itself. */}
                <If when={!!phoneNext()}>
                  <PhoneNext next={phoneNext()!} onPick={hand} />
                </If>
              </If>
              {remarks.list()}
              <Sketches idea={props.id} sketches={sketches()} onShow={() => hand({ say: "Show me another" })} onChanged={() => void readTalks().catch(() => {})} onDelete={askSketch} />
              <Builds idea={props.id} builds={builds()} />
              <Thoughts idea={props.id} thoughts={thoughts()} onAsk={(t) => hand({ about: t.words.replace(/\s+/g, " ") })} onOff={(t) => void goOffOn(t)} onOpen={(t) => open({ name: "talk", id: t.talk_id })} onDelete={askThought} />
              <Detours idea={props.id} detours={detours().detours} starting={beside()} onStarting={(is) => beside.set(is)} />
              <Talks idea={props.id} talks={talks()} onOpen={(id) => open({ name: "talk", id })} />
              <IdeaFiles id={props.id} onAsk={({ id, name }) => hand({ file: { id, name } })} onPull={(files) => hand({ say: files.length > 1 ? "Pull out what matters from these files" : "Pull out what matters from this file", draft: "files", files })} />
            </PaneBody>
          </If>
          <If when={!!idea() && view() === "ask"}>
            <Ask idea={idea()!} near={detours()} next={next()} onChanged={changed} />
          </If>
          <If when={!!idea() && view() === "page" && mode() === "read"}>{remarks.bar()}</If>
          {/* With no room beside the page, the conversation is a screen of its own, one press away. */}
          <If when={!!idea() && view() === "page" && !roomForPanel() && mode() === "read" && !remarks.busy()}>
            <View class="flex-row items-center gap-2 px-3 pt-2" style={{ paddingBottom: 10 + (isWide() ? 0 : safeArea().bottom) }}>
              <RowButton
                action="ask-teumi"
                testID="ask-open"
                accessibilityLabel="Ask Teumi about this idea"
                onPress={() => open({ name: "ask" })}
                class="min-h-11 flex-1 flex-row items-center rounded-md bg-raised px-3 active:bg-accent"
              >
                <Text class="w-5 font-mono text-row text-attention max-wide:text-input">❯</Text>
                <Text class="flex-1 text-body text-muted-foreground max-wide:text-input">{begun() ? "Go on with Teumi" : "Ask Teumi about this idea"}</Text>
              </RowButton>
              <TalkButton id={props.id} />
            </View>
          </If>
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
function Page(props: { idea: IdeaRow; words: () => JSX.Element; note: string; onWrite: () => void; /** Who may write. */ onComment?: () => void; /** While there is no sketch, and nothing else here offers one. */ onShow?: () => void }) {
  return (
    <View class="gap-4">
      <If when={!!props.idea.body?.trim()}>
        {props.words()}
      </If>
      <If when={!props.idea.body?.trim()}>
        <Note testID="idea-blank">Nothing is written yet. It fills in as you talk with Teumi.</Note>
      </If>
      <If when={props.note}>
        <Meta testID="idea-note">{props.note}</Meta>
      </If>
      <View class="-ml-3 flex-row flex-wrap items-center gap-2 max-wide:-ml-4">
        <Button testID="idea-write" action="edit-page" variant="ghost" size={isWide() ? "sm" : "md"} label={props.idea.body?.trim() ? "Edit the page" : "Write it myself"} onPress={props.onWrite} />
        <If when={!!props.onComment && !!props.idea.body?.trim()}>
          <Button testID="idea-comment" action="comment-page" variant="ghost" size={isWide() ? "sm" : "md"} label="Comment" onPress={() => props.onComment?.()} />
        </If>
        <If when={!!props.onShow && !!props.idea.body?.trim()}>
          <Button testID="idea-show-me" action="show-me" size={isWide() ? "sm" : "md"} label="Show me a sketch" onPress={() => props.onShow?.()} />
        </If>
      </View>
    </View>
  );
}

/** Where the conversation is a screen of its own, the page itself says what comes next, until there is one. */
function PhoneNext(props: { next: Next; onPick: (hand: Step["hand"]) => void }) {
  return (
    <View class="rounded-md bg-card p-4">
      <NextStep next={props.next} onPick={props.onPick} />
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
        <Button testID="idea-save" action="save-page" variant="primary" size={isWide() ? "md" : "lg"} label="Save" disabled={props.busy} onPress={props.onSave} />
        <Button testID="idea-cancel" action="stop-editing" variant="ghost" size={isWide() ? "md" : "lg"} label="Cancel" onPress={props.onCancel} />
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
          <Button testID="second-mine" action="show-mine" variant="primary" size={isWide() ? "md" : "lg"} label="Show mine" disabled={props.busy} onPress={props.onMine} />
          <Button testID="second-theirs" action="show-theirs" size={isWide() ? "md" : "lg"} label={`Show ${other()}`} disabled={props.busy} onPress={props.onTheirs} />
          <Button testID="second-write" action="keep-writing" variant="ghost" size={isWide() ? "md" : "lg"} label="Keep writing" onPress={props.onWrite} />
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

function Talks(props: { idea: string; talks: Talk[]; onOpen: (id: string) => void }) {
  return (
    <If when={props.talks.length > 0 || recordings(props.idea).length > 0}>
    <View testID="idea-talks" class="gap-1 border-t border-border pt-5">
      <SectionLabel>Notes and recordings</SectionLabel>
      <Recordings id={props.idea} />
      <Each of={props.talks} key={(t) => t.id}>
        {(talk) => (
          <RowButton
            action="open-talk"
            about={talk().title}
            testID={`talk-${talk().id}`}
            accessibilityLabel={`${talk().title}, ${roughWords(talk().chars)}`}
            onPress={() => props.onOpen(talk().id)}
            class="-mx-3 min-h-11 flex-row items-center gap-3 rounded-md px-3 py-2 hover:bg-accent/60 active:bg-accent"
          >
            <View class="flex-1 gap-0.5">
              <Text class="text-body font-medium text-foreground truncate max-wide:text-input">{talk().title}</Text>
              <Text class="text-meta text-muted-foreground truncate">{`${roughWords(talk().chars)} · added by ${whoOf(talk().by)}, ${ago(talk().created_at_ms)}`}</Text>
            </View>
            <Icon name="chevron" tone="subtle" />
          </RowButton>
        )}
      </Each>
    </View>
    </If>
  );
}

/** What was picked out of the talks, in the words it was said in. */
function Thoughts(props: { idea: string; thoughts: Thought[]; onAsk: (t: Thought) => void; onOff: (t: Thought) => void; onOpen: (t: Thought) => void; onDelete: (t: Thought) => void }) {
  const all = signal(false);
  /** The thought whose other choices are open. Focused (IDEA-028) shows the two that go on with it. */
  const wide = signal("");
  const rest = (id: string) => !focused() || wide() === id;
  cleanup(stopHearing);
  const few = () => (all() ? props.thoughts : props.thoughts.slice(0, FEW));
  return (
    <If when={props.thoughts.length > 0}>
      <View testID="idea-thoughts" class="gap-3 border-t border-border pt-5">
        <SectionLabel>{`What stood out · ${props.thoughts.length}`}</SectionLabel>
        <Each of={few()} key={(t) => t.id}>
          {(thought) => (
            <View testID={`thought-${thought().id}`} class="gap-1 border-l-4 border-border pl-3">
              <Text class="text-body leading-[1.5] text-foreground max-wide:text-input">{thought().words}</Text>
              {/* Where it was said is a line of its own where the three buttons fill the width. */}
              <Meta class="wide:hidden">{`From ${thought().talk_title}`}</Meta>
              <View class="flex-row flex-wrap items-center gap-x-1 max-wide:-ml-4 max-wide:gap-x-0">
                <Meta class="mr-1 max-wide:hidden">{`From ${thought().talk_title}`}</Meta>
                <HearThought idea={props.idea} thought={thought()} />
                <Button testID={`thought-ask-${thought().id}`} action="ask-about-thought" about={`“${thought().words}”`} variant="ghost" size={isWide() ? "sm" : "md"} label="Ask about it" onPress={() => props.onAsk(thought())} />
                <Button testID={`thought-off-${thought().id}`} action="go-off-on-thought" about={`“${thought().words}”`} variant="ghost" size={isWide() ? "sm" : "md"} label="Explore it" onPress={() => props.onOff(thought())} />
                <If when={rest(thought().id)}>
                  <Button testID={`thought-open-${thought().id}`} action="open-thought" about={`“${thought().words}”`} variant="ghost" size={isWide() ? "sm" : "md"} label="Open the notes" onPress={() => props.onOpen(thought())} />
                  <Button testID={`thought-delete-${thought().id}`} action="delete-thought" about={`“${thought().words}”`} variant="ghost" size={isWide() ? "sm" : "md"} label="Delete" onPress={() => props.onDelete(thought())} />
                </If>
                <If when={!rest(thought().id)}>
                  <Offer action="open-thought" about={`“${thought().words}”`} run={() => props.onOpen(thought())} />
                  <Offer action="delete-thought" about={`“${thought().words}”`} run={() => props.onDelete(thought())} />
                  <Button testID={`thought-more-${thought().id}`} action="more-of-thought" about={`“${thought().words}”`} variant="ghost" size={isWide() ? "sm" : "md"} label="More" onPress={() => wide.set(thought().id)} />
                </If>
              </View>
              <HearNote thought={thought()} />
            </View>
          )}
        </Each>
        <If when={props.thoughts.length > FEW}>
          <Button testID="thoughts-all" action="all-thoughts" variant="ghost" size="sm" class="self-start" label={all() ? "Show fewer" : `Show all ${props.thoughts.length}`} onPress={() => all.set(!all())} />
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
        <Text class="text-meta font-medium text-muted-foreground">The words</Text>
        <Input
          testID="talk-text"
          multiline
          value={props.talk.body}
          onChange={(e: { value: string }) => props.onType({ body: e.value })}
          placeholder="Paste it here, just as it is."
          accessibilityLabel="The words"
          class={`${EDITOR} h-80`}
        />
      </View>
      <View class="flex-row items-center gap-3">
        <Button testID="talk-add" action="add-talk" variant="primary" size={isWide() ? "md" : "lg"} label="Add it" disabled={props.busy} onPress={props.onAdd} />
        <Meta testID="idea-note" class="flex-1">
          {props.note || (props.talk.body.trim() ? roughWords(props.talk.body.length) : "It's kept word for word.")}
        </Meta>
      </View>
    </PaneBody>
  );
}

function TalkText(props: {
  idea: string;
  id: string;
  thoughts: Thought[];
  onSplit: (talk: Talk) => void;
  onClear: (talk: Talk) => void;
  onDelete: (talk: Talk) => void;
  onKept: (thought: Thought) => void;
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
      if (alive) note.set(error instanceof ApiError && error.status === 404 ? "These notes are gone. Someone deleted them." : "Can't reach these notes right now. Go back and open them again.");
    },
  );
  const { words, bar } = talkWords({ idea: props.idea, talk, thoughts: () => props.thoughts, onKept: props.onKept });
  return (
    <View class="flex-1">
      <PaneBody testID="talk-page">
        <If when={!talk()}>
          <Note testID="talk-note">{note()}</Note>
        </If>
        <If when={!!talk()}>
          <Meta>{`${roughWords(talk()!.chars)} · added by ${whoOf(talk()!.by)}, ${ago(talk()!.created_at_ms)}`}</Meta>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button testID="talk-split" action="split-talk" size={isWide() ? "sm" : "md"} label={props.thoughts.length > 0 ? "Pick out more" : "Pick out what matters"} onPress={() => props.onSplit(talk()!)} />
            <If when={props.thoughts.length > 0}>
              <Meta testID="talk-split-count">{props.thoughts.length === 1 ? "1 picked out so far" : `${props.thoughts.length} picked out so far`}</Meta>
              <Button testID="talk-clear" action="clear-thoughts" variant="ghost" size={isWide() ? "sm" : "md"} class="max-wide:-ml-4" label="Start afresh" onPress={() => props.onClear(talk()!)} />
            </If>
          </View>
          {words()}
          <Button testID="talk-delete" action="delete-talk" variant="ghost" size={isWide() ? "sm" : "md"} class="self-start -ml-3 max-wide:-ml-4" label="Delete these notes" onPress={() => props.onDelete(talk()!)} />
        </If>
      </PaneBody>
      {bar()}
    </View>
  );
}
