// Ask Teumi (standard §7, IDEA-005): the conversation about an idea, beside its page. The questions
// go to one task, on the person's own computer or in the cloud (IDEA-035, CloudSetup.tsx); its
// answers, its steps and what it wants to be allowed show here, so nobody has to open the task.

import { cleanup, computed, effect, platform, safeArea, Scroll, signal, Text, untracked, View } from "nsh";
import { Input, Menu, MenuItem } from "nsh/base";
import { offer } from "../actions";
import { asked as askedBack } from "../answers";
import { Button, Icon, IconButton, isWide, Meta, Note, Offer } from "../components";
import { StatusDot, Trail } from "../components/Status";
import { Transcript } from "../components/Transcript";
import { focused, keyLabel, roomForPanel } from "../config/ui";
import { type Detours, NONE } from "../detours";
import { followTask } from "../follow";
import { ApiError } from "../hub";
import { type AskAt, askFailure, askIdea, askPlace, type AskState, askState, CLOUD, ago, type Computer, dropFirst, type Earlier as EarlierOne, type Fill, type Given, GIVEN_MAX, givenFiles, type Going, goingNow, type Idea, keepAskPlace, keepGiven, keepNext, keepQuestion, keptNext, newKey, type Question, setGoing, takeFirst, typedQuestion } from "../ideas";
import { go, isAdmin, page } from "../store";
import { type Next, pressOf, type Step } from "../next";
import { failureOf, ideaTool, type Item } from "../transcript";
import { Answers } from "./Answers";
import { Approval, type ApprovalDetail, detailOf } from "./Approval";
import { CloudSetup } from "./CloudSetup";
import { build } from "./Build";
import { NextStep } from "./NextStep";
import { TalkButton } from "./Talk";

const POLL_MS = 5000;
/** How often the first words try again while the cloud computer is still starting. */
const STARTING_MS = 5000;
/** How long a cloud computer has to wake for a question before the page says that it is gone. */
const GONE_MS = 75_000;
/** At most this long the answers to a question wait for the page that was just saved. */
const SETTLE_MS = 3000;
const POPUP = "min-w-52 max-w-80 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]";
const ITEM = "h-9 max-wide:h-11 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent";

/** Sends the question while its box has the focus: the idea's screen owns the Send key, for its own
 * page and for this. */
let sendFocused: (() => void) | null = null;
export const sendQuestion = (): boolean => {
  sendFocused?.();
  return sendFocused !== null;
};

/** Handed over from the page: words or a file to ask about, words to send as they are, what somebody said out loud, or a talk to split. The conversation takes it up as
 * soon as it is there. */
export type Hand = { about: string } | { file: Given } | { say: string; start?: true; draft?: Fill; files?: string[]; comments?: string[]; quote?: string } | { split: string } | { talk: string };
export type Handed = Hand & { idea: string };
export const handed = signal<Handed | null>(null);
/** It is sent as it is. The rest goes into the box, for a person to go on with. */
const goes = (hand: Hand) => "say" in hand || "split" in hand || "talk" in hand;
/** How something said out loud reads until the hub answered with its words. */
const SAID = "What I just said";
/** How the thoughts of a talk are asked for, as the hub writes it: `SPLIT` in crates/hub/src/ideas/ask.rs. */
/** How long the hub may take to send a question again that a computer refused. */
const SENT_AGAIN_MS = 10_000;
const SPLIT_WORDS = "Pick out what matters in these notes";
/** A question that Teumi has: its words, whether files went with it, when something last happened to it,
 * and how to stop it. */
type Open = { words: string; files: boolean; at: number; stop: () => Promise<unknown> };
/** What waits for a sign-in, and since when: it goes on right after, not at a visit much later. */
let waited: { hand: Handed; at: number } | null = null;
const WAITED_MS = 10 * 60_000;

export function Ask(props: { idea: Idea; near: Detours; next: Next | null; onChanged: () => Promise<void> }) {
  const state = signal<AskState | null>(null);
  const text = signal(typedQuestion(props.idea.id));
  effect(() => keepQuestion(props.idea.id, text()));
  const files = signal(givenFiles(props.idea.id));
  effect(() => keepGiven(props.idea.id, files()));
  const note = signal("");
  const busy = signal(false);
  /** What was sent, until it shows in the conversation. */
  const sent = signal("");
  /** The task the hub made of it, by which it is known there: the same words can be said twice. */
  const sentAs = signal("");
  /** The conversation is all here, so what stands in it is how it is now. */
  const live = signal(false);
  /** What is on its way and not in the conversation yet, as it will read there. */
  const pending = signal("");
  /** What people said in the conversation as it stands, and as it stood when the last question went. */
  const said = signal<string[]>([]);
  /** The conversation there was before Start over, which the hub counts as earlier only once there is another. */
  const leftBehind = signal<EarlierOne | null>(null);
  let saidThen: string[] = [];
  /** The conversation shows it before the hub answers: a computer that sleeps wakes first. */
  const arrived = () => !!pending() && !!thread() && standsNow(saidThen, said(), pending());
  /** Teumi has something to do in the conversation. */
  const working = signal(false);
  const kept = keptNext(props.idea.id);
  /** The words the idea was started with, on their way to Teumi: nobody presses anything for them. */
  const first = signal("");
  /** One key for them however often, and from wherever, they are sent. */
  let firstKey = "";
  void takeFirst(props.idea.id).then((kept) => {
    if (!alive || !kept) return;
    firstKey = kept.key;
    if (kept.fresh) return first.set(kept.words);
    dropFirst(props.idea.id);
    if (!text().trim()) text.set(kept.words);
  });
  let key = kept.key || newKey();
  let asked = kept.asked;
  let fresh = kept.fresh;
  /** Nothing ever came of the conversation: its computer refused it. The next question starts anew. */
  let dead = false;
  let alive = true;
  let scroller: { scrollTo?: (o: { y?: number; animated?: boolean }) => void } | null = null;
  cleanup(() => {
    alive = false;
  });
  const look = async () => {
    try {
      const now = await askState(props.idea.id);
      if (!alive) return;
      const had = untracked(state);
      // A new conversation waits for its first question.
      if (fresh) {
        if (now.thread_id) leftBehind.set({ thread_id: now.thread_id, title: said()[0] ?? "", created_at_ms: 0 });
        now.thread_id = null;
      }
      if (JSON.stringify(had) !== JSON.stringify(now)) state.set(now);
    } catch (error) {
      if (alive && !untracked(state) && !(error instanceof ApiError && error.status === 401)) note.set(askFailure(error));
    }
  };
  void look();
  const clock = signal(Date.now());
  const timer = setInterval(() => {
    clock.set(Date.now());
    void look();
  }, POLL_MS);
  cleanup(() => clearInterval(timer));

  /** The conversations before the one on screen: after Start over, the one there was is among them. */
  const past = (): EarlierOne[] => {
    const now = state();
    const left = leftBehind();
    const all = now?.earlier ?? [];
    return left && left.thread_id !== now?.thread_id && !all.some((one) => one.thread_id === left.thread_id) ? [left, ...all] : all;
  };
  const online = () => state()?.computer?.presence === "online";
  const thread = () => state()?.thread_id ?? null;
  /** Where a new conversation goes: "cloud", a computer's id, or "" for the hub's own choice. */
  const place = signal(kept.place);
  /** The cloud computer that a new one takes the place of: its sign-in ended, or it is out of date. */
  const replaces = signal(kept.replaces);
  /** The workspace whose sign-in a new cloud computer copies, once one is there. */
  const loginFrom = signal("");
  /** The hub said that the sign-in it had is gone. */
  const signedOut = signal(false);
  /** Teumi asked something, and its answers stand as buttons over the box. */
  const asks = signal(false);
  /** The conversation in the cloud stopped because its sign-in ended. */
  const ended = signal(false);
  /** Teumi couldn't reach the idea's tools: the words it was asked, which are asked again. */
  const cutOff = signal("");
  /** What a button asked for ended with nothing saved: its words, which are asked again. */
  const idled = signal("");
  /** The computer came back without the conversation: what it was asked last, to ask in a new one. */
  const forgotAt = signal<Forgotten | null>(null);
  /** The hub sends such a question once more by itself: only when nothing came of that is it the person's turn. */
  const forgot = () => (forgotAt() && clock() - forgotAt()!.at > SENT_AGAIN_MS ? forgotAt() : null);
  /** The question that Teumi has and did not finish, when something last happened to it, and how to stop it. */
  const open = signal<Open | null>(null);
  /** The next question starts the cloud computer over, unless it is connected by then. */
  const restart = signal(false);
  /** Asked for with that press, and it did not go: whole, to go again as it is. */
  const undone = signal<{ what: Question; words: string } | null>(null);
  /** The press on that is at work, before the question is on its way. */
  const restarting = signal(false);
  /** The cloud computer has a question and is not there: it went away, or never came up. */
  const gone = () => !lost() && wentAway(state()?.computer, open()?.at, clock());
  /** The cloud computer sleeps or starts, so what is asked waits for it. */
  const waking = () => inCloud() && state()?.computer?.away_since !== undefined;
  /** What is said while it does. */
  const wakes = () => (restart() ? "Starting the cloud computer again. It takes about half a minute." : waking() ? "Starting the cloud computer. It takes about half a minute." : "");
  /** What went last from here, whole: with its files and what the button said it is for. */
  let lastPut: { what: Question; shown: string } | null = null;
  /** Something said out loud that did not go: which notes it is, to send it again. */
  const unsent = signal("");
  const mineOnline = () => (state()?.computers ?? []).filter((c) => c.presence === "online");
  /** What was picked counts for a new conversation: here, or on this device the last time. */
  const picked = () => {
    if (thread() && !lost()) return "";
    if (place()) return place();
    const last = askPlace();
    return (last === CLOUD && isAdmin()) || mineOnline().some((c) => c.id === last) ? last : "";
  };
  /** The computer the next question goes to is the one in the cloud: a new conversation goes there when
   * none of the person's own is connected, without asking them. */
  const inCloud = () => {
    if (picked()) return picked() === CLOUD;
    // One that began in the cloud goes on there, as a new one too.
    if (thread() && (!lost() || state()?.computer?.cloud)) return !!state()?.computer?.cloud;
    return mineOnline().length === 0 && (isAdmin() || !!state()?.cloud);
  };
  /** It has to be made first, which takes a sign-in to copy. */
  const unmade = () => inCloud() && (!state()?.cloud || signedOut() || !!replaces());
  /** The conversation's computer is not there any more, or knows nothing of it: it can be read, and the
   * next one is new. */
  const lost = () => !!thread() && !!state() && (!state()!.computer || !!state()!.over);
  /** Nothing can answer: no conversation that goes on, and no computer to have one on. */
  const nowhere = () => {
    if (!state() || (thread() && !lost())) return false;
    if (inCloud()) return unmade() && !loginFrom();
    return !(picked() ? mineOnline().some((c) => c.id === picked()) : online() || mineOnline().length > 0);
  };
  /** Who can be picked: what is connected, and what was picked before it went. */
  const choices = () => (state()?.computers ?? []).filter((c) => c.presence === "online" || c.id === place());
  const pick = (id: string) => {
    keepAskPlace(id);
    // The conversation there is stays when it is there already.
    if (thread() && !lost()) return void (id !== (inCloud() ? CLOUD : state()?.computer?.id) && startOver(id));
    place.set(id);
  };
  const where = (): AskAt | undefined => {
    if (inCloud()) return { machine_id: CLOUD, ...(loginFrom() ? { login_from: loginFrom() } : {}), ...(replaces() ? { replaces: replaces() } : restart() ? { restart: true as const } : {}) };
    return picked() ? { machine_id: picked() } : undefined;
  };
  // A trip to the sign-in comes back to the same choice. Anywhere else, the conversation there is
  // stands again.
  cleanup(() => {
    // A question whose answer was lost is asked again as the same one, at the same place.
    const away = untracked(unmade) || !!keptNext(props.idea.id).asked;
    keepNext(props.idea.id, { place: untracked(place), fresh: away && fresh, replaces: away ? untracked(replaces) : "" });
  });
  const down = () => scroller?.scrollTo?.({ y: 1e7, animated: true });

  /** The first words are on their way: what is typed meanwhile waits for them. */
  const queued = () => !!first() && !signedOut();
  const send = () => {
    if (queued()) return;
    const question = text().trim();
    const ids = files().map((f) => f.id);
    return question ? put({ text: question, ...(ids.length > 0 ? { files: ids } : {}), ...(question === begun ? { start: true } : {}) }, question) : undefined;
  };
  /** The first words when they did not go through: sent by hand, they are still what the idea starts from. */
  let begun = "";
  /** Teumi has them, from here or from another window. */
  const firstDone = () => {
    dropFirst(props.idea.id);
    if (alive) first.set("");
  };
  const begin = async (words: string) => {
    if (await put({ text: words, start: true }, words)) firstDone();
  };
  /** They did not go: another try while the cloud computer starts, the sign-in that is missing first, or
   * else they are in the box to send by hand. */
  const firstRefused = () => {
    const words = first();
    if (!words || starting() || signedOut()) return;
    begun = words;
    if (!text().trim()) text.set(words);
    firstDone();
  };
  /** The cloud computer was still starting when it was asked last. */
  const starting = signal(false);
  /** `shown` is how it reads in the conversation. */
  const put = async (what: Question, shown: string, held = false) => {
    if (busy() && !held) return false;
    // The same question after a lost answer is the same question.
    const same = JSON.stringify([what, fresh || dead, place()]);
    if ("start" in what && firstKey && (shown === first() || shown === begun)) key = firstKey;
    // One that two windows wait for goes once.
    else if ("talk" in what) key = `said.${what.talk}`;
    else if (same !== asked) key = newKey();
    asked = same;
    keepNext(props.idea.id, { key, asked });
    busy.set(true);
    const cloud = inCloud();
    let end = (_with: { error: unknown } | null) => {};
    // What was in the box is on its way now, and comes back only if it doesn't go.
    const box: Boxed | null = untracked(() => (text().trim() === shown ? { text: text(), files: "text" in what && !what.draft ? files().filter((f) => what.files?.includes(f.id)) : [] } : null));
    if (box) {
      text.set("");
      files.set(untracked(files).filter((f) => !box.files.includes(f)));
    }
    setGoing(props.idea.id, { shown, cloud, box, end: new Promise((done) => (end = done)) });
    const over = (failed: { error: unknown } | null = null) => {
      if (alive) pending.set("");
      setGoing(props.idea.id, null);
      end(failed);
    };
    note.set("");
    unsent.set("");
    lastPut = { what, shown };
    saidThen = untracked(said);
    pending.set(shown);
    const forgotten = !!untracked(forgot);
    const before = fresh || (dead && !forgotten) || lost() ? null : thread();
    try {
      const answer = await askIdea(props.idea.id, what, key, fresh || dead, where());
      keepNext(props.idea.id, { key: "", asked: "" });
      if (!alive) {
        // It went, and the page was left meanwhile: nothing of it waits for the next visit.
        keepNext(props.idea.id, { fresh: false, replaces: "" });
        over();
        return true;
      }
      asked = "";
      fresh = false;
      dead = false;
      restart.set(false);
      undone.set(null);
      signedOut.set(false);
      starting.set(false);
      replaces.set("");
      loginFrom.set("");
      place.set("");
      note.set("");
      sentAs.set(answer.task_id);
      // Said out loud, it reads as its words.
      if (answer.text) lastPut = { what, shown: answer.text };
      sent.set(answer.text ?? shown);
      const now = state();
      state.set({ thread_id: answer.thread_id, computer: answer.computer, computers: now?.computers ?? [answer.computer], cloud: answer.computer.cloud ? answer.computer.id : now?.cloud });
      if (before && answer.thread_id !== before) note.set(forgotten ? "This is a new conversation. The earlier one is above." : "Teumi started over, so this is a new conversation. The earlier one is above.");
      if (answer.computer.presence !== "online") note.set(`${answer.computer.name} is not connected. Teumi answers when it is.`);
      down();
      // Not busy any more, the next one in line goes out at once: all of this one is over before that.
      over();
      busy.set(false);
      return true;
    } catch (error) {
      if (alive && arrived()) {
        // Only the hub's answer was lost: the question stands in the conversation, and is not sent twice.
        keepNext(props.idea.id, { key: "", asked: "" });
        asked = "";
        restart.set(false);
        undone.set(null);
        over();
        void look();
        busy.set(false);
        return true;
      }
      over({ error });
      if (alive) {
        putBack(box);
        refused(error, cloud, shown, what);
      } else if (box) {
        if (!typedQuestion(props.idea.id).trim()) keepQuestion(props.idea.id, box.text);
        keepGiven(props.idea.id, withFiles(givenFiles(props.idea.id), box.files));
      }
      void look();
    }
    busy.set(false);
    return false;
  };
  /** A question that did not go is in the box again, over what was typed meanwhile. */
  const putBack = (box: Boxed | null) => {
    if (!box) return;
    const typed = text();
    if (typed.trim() !== box.text.trim()) text.set(typed.trim() ? `${box.text.trimEnd()}\n${typed}` : box.text);
    files.set(withFiles(files(), box.files));
  };
  /** Why a question did not go, and the way on where there is one. */
  const refused = (error: unknown, cloud: boolean, shown: string, what?: Question) => {
    note.set(askFailure(error, cloud));
    // What was pressed meanwhile counted on this one.
    const next = untracked(handed);
    if (next && next.idea === props.idea.id && goes(next)) {
      if ("talk" in next) unsent.set(next.talk);
      handed.set(null);
    }
    if (what && "talk" in what) unsent.set(what.talk);
    starting.set(error instanceof ApiError && error.code === "cloud_starting");
    if (cloud && error instanceof ApiError) {
      if (starting() && first()) note.set("");
      if (["no_sign_in", "invalid_state"].includes(error.code)) signedOut.set(true);
      if (["no_agent", "old_runner", "old_agent"].includes(error.code)) renew();
    }
    if (shown === first()) firstRefused();
  };
  // Asked before this page was closed and opened again, and still on its way.
  const before = goingNow(props.idea.id);
  if (before) {
    busy.set(true);
    sent.set(before.shown);
    note.set("Your question is on its way…");
    void before.end.then(async (failed) => {
      if (!alive) return;
      if (!failed) {
        fresh = false;
        replaces.set("");
        place.set("");
        key = newKey();
        asked = "";
      } else putBack(before.box);
      await look();
      if (!alive) return;
      note.set("");
      if (failed) {
        sent.set("");
        refused(failed.error, before.cloud, before.shown);
      }
      // Last: the next one in line goes out at once.
      busy.set(false);
    });
  }
  /** Typed in the frame of a question, which is gone by now: words that don't go through wait in the
   * box. */
  const instead = async (words: string) => {
    if (words.trim() && (await put({ text: words.trim() }, words.trim()))) return;
    const box = text().trimEnd();
    if (box === words.trim()) return;
    text.set(box ? `${box}\n${words}` : words);
    // The panel may be closed by now.
    keepQuestion(props.idea.id, text());
  };
  const give = (file: Given) => {
    note.set("");
    if (files().some((f) => f.id === file.id)) return;
    if (files().length >= GIVEN_MAX) return note.set(`${GIVEN_MAX} files at most go with one question.`);
    files.set([...files(), file]);
  };
  const startOver = (at = "") => {
    const now = state();
    if (!now) return;
    if (now.thread_id) leftBehind.set({ thread_id: now.thread_id, title: untracked(said)[0] ?? "", created_at_ms: 0 });
    place.set(at || (now.computer?.cloud ? CLOUD : ""));
    fresh = true;
    ended.set(false);
    undone.set(null);
    open.set(null);
    cutOff.set("");
    idled.set("");
    sent.set("");
    working.set(false);
    note.set("");
    state.set({ ...now, thread_id: null });
  };
  /** The computer knows nothing of this conversation any more: the same question, in a new one. */
  const askAnew = () => {
    const had = forgot();
    if (!had || busy()) return;
    void put(lastOf(had.words), had.words);
  };
  /** Whether it can be asked again as it was: which files or which notes went along only this page knows. */
  const whole = () => !!forgot() && !!forgot()!.words && (lastPut?.shown === forgot()!.words || (!forgot()!.files && forgot()!.words !== SPLIT_WORDS));
  /** Asks the same again in a new conversation, which connects Teumi to its tools anew. */
  const askAgain = () => {
    const words = cutOff();
    if (!words || busy()) return;
    const same = lastOf(words);
    startOver();
    void put(same, words);
  };
  /** The cloud computer is gone with a question of the person's: it starts again, and gets the same one. */
  const askRestarted = async () => {
    const had = open();
    if (!had || busy() || restarting()) return;
    restarting.set(true);
    // Nothing else goes meanwhile: it would take this one's place.
    busy.set(true);
    // It must not come up with the old question and answer that one too.
    await Promise.race([had.stop().catch(() => {}), new Promise((done) => setTimeout(done, STARTING_MS))]);
    restarting.set(false);
    restart.set(true);
    const same = lastPut?.shown === had.words || (!had.files && had.words !== SPLIT_WORDS);
    const what = lastOf(had.words);
    // Which files or which notes went with it is known only where it was asked.
    if (!same) {
      busy.set(false);
      return note.set("Teumi's cloud computer starts with your next question. Press or ask that again.");
    }
    // It goes on in this conversation. One that Teumi knows nothing of any more the hub starts anew.
    if (!(await put(what, had.words, true)) && !("talk" in what)) undone.set({ what, words: had.words });
  };
  /** What was asked with these words: as it went from here, or what the button of these words asks. */
  const lastOf = (words: string): Question => {
    if (lastPut?.shown === words) return lastPut.what;
    const press = pressOf(words);
    return press && "say" in press ? { text: words, ...(press.start ? { start: true as const } : {}), ...(press.draft ? { draft: press.draft } : {}) } : { text: words };
  };
  /** Only what can be asked again whole: which talk or which files a press was for is known here alone. */
  const again = () => (idled() && (lastPut?.shown === idled() || pressOf(idled())) ? idled() : "");
  /** A new cloud computer in place of the one there is, and with it a new conversation. */
  const renew = () => {
    const said = note();
    replaces.set(state()?.cloud ?? "");
    startOver(CLOUD);
    note.set(said);
  };
  /** What a button handed over last: pressed again while Teumi is at it, it is the same press. */
  let pressed = "";
  effect(() => {
    const now = handed();
    if (now && now.idea === props.idea.id && JSON.stringify(now) === pressed && (busy() || working())) return untracked(() => handed.set(null));
    // What is sent at once waits until it is known where it can go, and for the question before it.
    if (!now || now.idea !== props.idea.id || (goes(now) && (!state() || busy() || !!first()))) return;
    // A sign-in that is still being read, or missing, is asked for below; then this goes by itself.
    if (goes(now) && nowhere() && inCloud()) return;
    const late = waited?.hand === now && Date.now() - waited.at > WAITED_MS;
    waited = null;
    if (late) return untracked(() => handed.set(null));
    untracked(() => {
      handed.set(null);
      pressed = goes(now) ? JSON.stringify(now) : "";
      // The next thing is to type the question, so the cursor is in the box: letters typed beside it are
      // the page's shortcuts.
      if ("about" in now || "file" in now) queueMicrotask(() => alive && box?.focus?.());
      if ("about" in now) text.set(`${text().trim() ? `${text().trimEnd()}\n` : ""}About “${now.about}”: `);
      else if ("file" in now) give(now.file);
      else if (nowhere()) {
        note.set("Connect your computer first, then press that again.");
        if ("talk" in now) unsent.set(now.talk);
      } else if ("talk" in now) void put({ talk: now.talk }, SAID);
      else if ("say" in now) void put({ text: now.say, ...(now.start ? { start: true as const } : {}), ...(now.draft ? { draft: now.draft } : {}), ...(now.files?.length ? { files: now.files } : {}), ...(now.comments?.length ? { comments: now.comments } : {}), ...(now.quote ? { quote: now.quote } : {}) }, now.say);
      else void put({ split: now.split }, SPLIT_WORDS);
    });
  });
  /** The first words go as soon as it is known where: the page opens on them, so nobody waits for a press. */
  effect(() => {
    const words = first();
    if (!words || !state() || busy()) return;
    // Another window took them to Teumi already.
    if (thread() && !lost()) return untracked(firstDone);
    if (nowhere() || signedOut()) return;
    if (!starting()) return untracked(() => void begin(words));
    const soon = setTimeout(async () => {
      // Another window may have gone first meanwhile: then this is over, and nothing goes twice.
      await look();
      if (alive && first() === words && !busy() && !(thread() && !lost())) void begin(words);
    }, STARTING_MS);
    cleanup(() => clearTimeout(soon));
  });
  /** What was said goes by itself, too, once the cloud computer is there. */
  effect(() => {
    const talk = unsent();
    if (!talk || !starting() || busy()) return;
    const soon = setTimeout(() => alive && void put({ talk }, SAID), STARTING_MS);
    cleanup(() => clearTimeout(soon));
  });
  /** The words nobody has to press anything for any more: the first ones, or what was just sent. */
  const going = () => first() || pending();
  /** What happens to them until the conversation has them. */
  const doing = () => {
    if (!busy() && !starting()) return nowhere() || signedOut() ? "" : "Getting ready…";
    return !inCloud() ? "Getting Teumi…" : state()?.cloud && !starting() ? "Waking Teumi in the cloud…" : "Starting your cloud computer. The first time takes about half a minute.";
  };
  // Left for anything but a sign-in, what was pressed does not wait for the next visit.
  cleanup(() => {
    const hand = untracked(handed);
    if (hand?.idea !== props.idea.id) return;
    if (untracked(page).name !== "terminal") handed.set(null);
    else waited = { hand, at: Date.now() };
  });
  /** The computer the header names, and whether it can answer. */
  const at = () => {
    if (!state()) return null;
    if (inCloud()) return { name: "in the cloud", online: !unmade() || !!loginFrom() };
    const c = state()?.computers.find((each) => each.id === picked()) ?? state()?.computer ?? (thread() ? undefined : mineOnline()[0]);
    return c ? { name: `on ${c.name}`, online: c.presence === "online" } : null;
  };
  const mine = () => void send();
  const press = (hand: Step["hand"]) => ("build" in hand ? void build(props.idea.id) : handed.set({ ...hand, idea: props.idea.id }));
  const still = () => !!props.next && live() && !!thread() && !!state() && !busy() && !working() && !lost() && !ended() && !cutOff() && !forgot() && online() && !first();
  const idle = () => still() && !asks();
  const waits = () => still() && asks() && props.next!.steps.some((step) => step.id === "build-it");
  let box: { focus?: () => void } | null = null;
  offer({ id: "ask-teumi", off: nowhere, run: () => box?.focus?.() });
  cleanup(() => {
    if (sendFocused === mine) sendFocused = null;
  });

  return (
    <View testID="ask-panel" class="flex-1">
      <View class="h-11 flex-row items-center gap-2 px-4">
        {/* On a screen of its own, the screen's header says it. */}
        <If when={roomForPanel()}>
          <Text role="header" class="text-body font-semibold text-foreground">
            Ask Teumi
          </Text>
        </If>
        <If when={!!at()}>
          <View class="flex-1 flex-row items-center gap-1">
            <StatusDot testID="ask-computer" status={at()!.online ? "online" : "offline"} label={at()!.online ? "Connected" : "Not connected"} />
            <If when={!isAdmin()}>
              <Meta class="flex-1 truncate">{placeWords(at()!)}</Meta>
            </If>
            <If when={isAdmin()}>
              <Places name={at()!.name} online={at()!.online} computers={choices()} picked={inCloud() ? CLOUD : picked() || (state()?.computer?.id ?? mineOnline()[0]?.id ?? "")} onPick={pick} />
              <View class="flex-1" />
            </If>
          </View>
        </If>
        <If when={!at()}>
          <View class="flex-1" />
        </If>
        <If when={!!thread()}>
          <Button testID="ask-fresh" action="start-over" variant="ghost" size="sm" label="Start over" onPress={() => startOver()} />
        </If>
      </View>
      <Scroll testID="ask-scroll" class="flex-1" ref={(r: unknown) => (scroller = r as typeof scroller)}>
        <View class="gap-4 p-4">
          <If when={past().length > 0}>
            <Earlier all={past()} />
          </If>
          <If when={!!going() && !thread()}>
            <View class="gap-4">
              <Transcript items={[{ id: "first", key: "first", kind: "user", seq: 0, text: going() }]} running={false} agent="Teumi" />
              <If when={!!doing()}>
                <View class="flex-row items-center gap-2">
                  <Meta testID="ask-going" class="shrink">
                    {doing()}
                  </Meta>
                  <Trail />
                </View>
              </If>
            </View>
          </If>
          <If when={!going() && !thread() && !nowhere() && !!state()}>
            <View testID="ask-empty" class="gap-3">
              <If when={!!props.next}>
                <NextStep next={props.next!} onPick={press} />
              </If>
              {/* A cloud computer that isn't made yet says its own line below. */}
              <If when={!unmade()}>
              <Meta>{inCloud() ? "Teumi changes the page as you go, and Undo takes that back." : "Teumi asks before it changes the page, unless you told it not to on that computer."}</Meta>
              </If>
            </View>
          </If>
          <If when={!!state() && unmade()}>
            <CloudSetup idea={props.idea.id} again={!!replaces() || signedOut()} made={state()?.cloud} going={!!going()} onReady={(id) => loginFrom.set(id)} />
          </If>
          <If when={!thread() && nowhere() && !inCloud()}>
            <NoComputer known={(state()?.computers.length ?? 0) > 0} onCloud={isAdmin() ? () => pick(CLOUD) : undefined} />
          </If>
          <Each of={thread() ? [thread()!] : []} key={(id) => id}>
            {(id) => <Conversation id={id()} cloud={inCloud()} sent={sent()} idea={props.idea} near={props.near} onChanged={props.onChanged} onSay={(words) => void instead(words)} busy={busy()} over={lost()} sentAs={sentAs()} onAnswer={(words) => void put({ text: words }, words)} onAsks={(is) => asks.set(is)} onWorking={(is) => working.set(is)} onLive={(is) => live.set(is)} onNew={down} onDead={(is) => (dead = is)} onEnded={(is) => ended.set(is)} onCutOff={(words) => cutOff.set(words)} onIdled={(words) => idled.set(words)} onForgot={(is) => forgotAt.set(is)} onSaid={(all) => said.set(all)} wakes={wakes()} onOpen={(is) => open.set(is)} gone={gone()} />}
          </Each>
          <If when={!!pending() && !!thread()}>
            <View testID="ask-pending" class="gap-3">
              <If when={!arrived()}>
                <View class="border-l-4 border-attention bg-raised py-3 pl-3 pr-4 max-wide:-mx-4">
                  <Text class="text-body font-medium leading-[1.5] text-foreground max-wide:text-input">{pending()}</Text>
                </View>
              </If>
              {/* Once the conversation has it, that says what it waits for. */}
              <If when={!arrived() || !working()}>
                <View class="flex-row items-center gap-2">
                  <If when={!!wakes()}>
                    <Meta testID="ask-waking" class="shrink">{wakes()}</Meta>
                  </If>
                  <Trail />
                </View>
              </If>
            </View>
          </If>
          <If when={lost() && !pending()}>
            <View testID="ask-lost" class="gap-2">
              <Note>Teumi can't go on with this conversation, because the computer it was on is gone or was started over. You can still read it here. Your next question starts a new one.</Note>
              <Button testID="ask-lost-new" size={isWide() ? "sm" : "md"} class="self-start" label="Start a new conversation" onPress={() => startOver()} />
            </View>
          </If>
          <If when={gone() && !pending() && isAdmin()}>
            <View testID="ask-gone-away" class="gap-3 rounded-md border-2 border-attention p-4">
              <View class="gap-1">
                <Text class="text-body font-semibold text-foreground max-wide:text-input">Teumi's cloud computer isn't answering</Text>
                <Text class="text-row leading-[1.45] text-muted-foreground">It went away before it was done with your question. Your page is safe. This starts it again, which takes about half a minute, and asks the same once more.</Text>
              </View>
              <Button testID="ask-restart" action="ask-restart" variant="primary" size={isWide() ? "sm" : "md"} class="self-start" label={restarting() ? "Starting it…" : "Start it and ask again"} busy={restarting()} disabled={busy() || restarting()} onPress={() => void askRestarted()} />
            </View>
          </If>
          <If when={!!cutOff() && !pending() && !lost()}>
            <View testID="ask-cut-off" class="gap-3 rounded-md border-2 border-attention p-4">
              <View class="gap-1">
                <Text class="text-body font-semibold text-foreground max-wide:text-input">Teumi couldn't reach your idea</Text>
                <Text class="text-row leading-[1.45] text-muted-foreground">Nothing was changed. Try again asks the same in a new conversation, which connects it afresh.</Text>
              </View>
              <Button testID="ask-again" action="ask-again" variant="primary" size={isWide() ? "sm" : "md"} class="self-start" label="Try again" disabled={busy()} onPress={askAgain} />
            </View>
          </If>
          <If when={!!forgot() && !pending() && !lost()}>
            <View testID="ask-forgot" class="gap-3 rounded-md border-2 border-attention p-4">
              <View class="gap-1">
                <Text class="text-body font-semibold text-foreground max-wide:text-input">Teumi lost this conversation</Text>
                <Text class="text-row leading-[1.45] text-muted-foreground">{`Its computer came back without it. Your page is safe, and you can still read what was said here. ${whole() ? `This asks your last question again${forgot()?.anew ? ", in a new conversation" : ""}.` : forgot()?.anew ? "Your next question starts a new one. Ask your last one again there." : "Ask your last question again to go on."}`}</Text>
              </View>
              <If when={whole()}>
                <Button testID="ask-anew" action="ask-again" variant="primary" size={isWide() ? "sm" : "md"} class="self-start" label="Ask it again" disabled={busy()} onPress={askAnew} />
              </If>
            </View>
          </If>
          <If when={!!again() && !cutOff() && !pending() && !lost()}>
            <View testID="ask-idled" class="gap-3 rounded-md border-2 border-attention p-4">
              <View class="gap-1">
                <Text class="text-body font-semibold text-foreground max-wide:text-input">Nothing was saved</Text>
                <Text class="text-row leading-[1.45] text-muted-foreground">Teumi stopped before it had anything to keep. You can have it try once more, or say what you want differently.</Text>
              </View>
              <Button testID="ask-once-more" action="ask-once-more" variant="primary" size={isWide() ? "sm" : "md"} class="self-start" label="Try again" disabled={busy()} onPress={() => void put(lastOf(again()), again())} />
            </View>
          </If>
          <If when={!!undone() && !pending() && !busy()}>
            <View testID="ask-undone" class="gap-3 rounded-md border-2 border-attention p-4">
              <View class="gap-1">
                <Text class="text-body font-semibold text-foreground max-wide:text-input">Teumi doesn't have your question yet</Text>
                <Text class="text-row leading-[1.45] text-muted-foreground">{`Its cloud computer didn't start this time. “${undone()!.words.length > 80 ? `${undone()!.words.slice(0, 80)}…` : undone()!.words}” is kept here.`}</Text>
              </View>
              <Button testID="ask-undone-again" action="ask-once-more" variant="primary" size={isWide() ? "sm" : "md"} class="self-start" label="Ask it again" onPress={() => void put(undone()!.what, undone()!.words)} />
            </View>
          </If>
          <If when={!!unsent() && !pending() && !busy()}>
            <View testID="ask-unsent" class="gap-3 rounded-md border-2 border-attention p-4">
              <View class="gap-1">
                <Text class="text-body font-semibold text-foreground max-wide:text-input">Teumi doesn't have what you said yet</Text>
                <Text class="text-row leading-[1.45] text-muted-foreground">Its words are kept with this idea, under Notes and recordings.</Text>
              </View>
              <Button testID="ask-say-again" action="send-said" variant="primary" size={isWide() ? "sm" : "md"} class="self-start" label="Send it" disabled={nowhere()} onPress={() => void put({ talk: unsent() }, SAID)} />
            </View>
          </If>
          <If when={ended() && inCloud() && isAdmin()}>
            <View testID="ask-ended" class="gap-3 rounded-md border-2 border-attention p-4">
              <View class="gap-1">
                <Text class="text-body font-semibold text-foreground max-wide:text-input">Sign in again to go on</Text>
                <Text class="text-row leading-[1.45] text-muted-foreground">The sign-in Teumi uses in the cloud has ended. With a new one, your next question starts a new conversation.</Text>
              </View>
              <Button testID="ask-renew" action="renew-cloud" variant="primary" size={isWide() ? "sm" : "md"} class="self-start" label="Continue" onPress={renew} />
            </View>
          </If>
          <If when={!!thread() && !!state()?.computer && !online() && isAdmin()}>
            <View testID="ask-off" class="gap-2">
              <Note>{`${state()!.computer!.name} is not connected. Teumi answers there when it is, or in the cloud now, in a new conversation.`}</Note>
              <Button testID="ask-cloud-instead" action="ask-in-cloud" size={isWide() ? "sm" : "md"} class="self-start" label="Ask in the cloud" onPress={() => startOver(CLOUD)} />
            </View>
          </If>
        </View>
      </Scroll>
      {/* A question of Teumi's is open: it can wait, and the app can be built as the page is (APP-007). */}
      <If when={waits()}>
        <View class="px-4 pt-2">
          <NextStep small next={{ ...props.next!, steps: props.next!.steps.filter((step) => step.id === "build-it") }} onPick={press} />
        </View>
      </If>
      {/* Nothing is being asked and nothing is on its way: what could come next, one press each. */}
      <If when={idle()}>
        <View class="px-4 pt-2">
          <NextStep small next={props.next!} onPick={press} />
        </View>
      </If>
      <View class="gap-1 px-3 pt-2" style={{ paddingBottom: 10 + (isWide() ? 0 : safeArea().bottom) }}>
        <View
          onFocusIn={() => (sendFocused = mine)}
          onFocusOut={() => {
            if (sendFocused === mine) sendFocused = null;
          }}
          class="gap-1 rounded-md bg-raised px-3 py-2"
        >
          <Each of={files()} key={(f) => f.id}>
            {(f) => (
              <View testID={`ask-file-${f().id}`} class="flex-row items-center gap-2 pl-5">
                <Meta class="flex-1 truncate">{f().name}</Meta>
                <IconButton testID={`ask-file-drop-${f().id}`} action="leave-file-out" about={f().name} icon="close" label={`Ask without ${f().name}`} large={!isWide()} onPress={() => files.set(files().filter((other) => other.id !== f().id))} />
              </View>
            )}
          </Each>
          <View class="flex-row items-start">
            <Text class="w-5 pt-px font-mono text-row leading-[1.5] text-attention max-wide:text-input">❯</Text>
            <Input
              testID="ask-text"
              ref={(r: unknown) => (box = r as typeof box)}
              multiline
              value={text()}
              onChange={(e: { value: string }) => text.set(e.value)}
              placeholder={files().length === 0 ? (asks() && thread() ? "Or say it your own way" : "Say what you think, or ask") : files().length === 1 ? "What do you want to know from this file?" : "What do you want to know from these files?"}
              accessibilityLabel="Ask about this idea"
              class="max-h-40 min-h-6 flex-1 text-body leading-[1.5] text-foreground placeholder:text-muted-foreground max-wide:text-input"
            />
          </View>
          <View class="flex-row items-center gap-1">
            <View class="flex-1" />
            <If when={platform.desktop}>
              <Text class="font-mono text-label text-muted-foreground">{`${keyLabel("session.send")} to send`}</Text>
            </If>
            <TalkButton id={props.idea.id} />
            <Button testID="ask-send" action="send-question" variant="primary" size={isWide() ? "sm" : "md"} label="Ask" disabled={busy() || queued() || !text().trim() || nowhere()} onPress={() => void send()} />
          </View>
        </View>
        <If when={note()}>
          <View class="flex-row items-center gap-2 px-1">
            <Meta testID="ask-note" class="shrink">
              {note()}
            </Meta>
            <If when={busy()}>
              <Trail />
            </If>
          </View>
        </If>
      </View>
    </View>
  );
}

/** Where Teumi answers. Focused (IDEA-028) says whether it can, and its menu says where. */
const placeWords = (at: { name: string; online: boolean }) => (!focused() ? at.name : at.online ? "Ready" : "Not connected");

/** Where Teumi answers, as the header says it, and a press to change it: what is connected, or the cloud. */
function Places(props: { name: string; online: boolean; computers: { id: string; name: string; presence: string }[]; picked: string; onPick: (id: string) => void }) {
  const all = () => [...props.computers, { id: CLOUD, name: "The cloud", presence: "online" }];
  const label = (c: { name: string; presence: string }) => (c.presence === "online" ? c.name : `${c.name}, not connected`);
  const add = () => go({ name: "device", code: "" });
  return (
    <>
      <Each of={all().filter((c) => c.id !== props.picked)} key={(c) => c.id}>
        {(c) => <Offer action="answer-from" about={c().name} run={() => props.onPick(c().id)} />}
      </Each>
      <Offer action="add-computer" run={add} />
      <Menu
        placement="bottom"
        align="start"
        offset={6}
        popupClass={POPUP}
        backdropClass="bg-scrim"
        trigger={
          <View testID="ask-places" accessibilityLabel={`Teumi answers ${props.name}. Change`} class="h-7 shrink flex-row items-center gap-1 rounded-sm px-1 hover:bg-accent max-wide:h-11">
            <Text class="shrink text-meta text-muted-foreground truncate">{placeWords(props)}</Text>
            <Icon name="chevron-down" tone="muted-foreground" class="size-3" />
          </View>
        }
      >
        <Each of={all()} key={(c) => c.id}>
          {(c) => (
            <MenuItem testID={`ask-place-${c().id}`} class={ITEM} onSelect={() => props.onPick(c().id)}>
              <Text class={c().id === props.picked ? "text-popover-foreground" : "text-muted-foreground"}>{label(c())}</Text>
            </MenuItem>
          )}
        </Each>
        <MenuItem testID="ask-place-add" class={ITEM} onSelect={add}>
          <Text class="text-muted-foreground">Add a computer…</Text>
        </MenuItem>
      </Menu>
    </>
  );
}

/** The two steps to a computer that can answer, for someone who may not start cloud work, or who picked
 * a computer that went away since: then the cloud is one press off. */
function NoComputer(props: { known: boolean; onCloud?: () => void }) {
  return (
    <View testID="ask-nowhere" class="gap-3 rounded-md border-2 border-attention p-4">
      <View class="gap-1">
        <Text class="text-body font-semibold text-foreground max-wide:text-input">Teumi answers from your own computer</Text>
        <Text class="text-row leading-[1.45] text-muted-foreground">
          {props.known ? "Yours is not connected right now. In a terminal on it, run this and leave it open:" : "Add yours once. After that, this keeps it connected while it runs:"}
        </Text>
      </View>
      <View class="rounded-sm bg-card px-3 py-2">
        <Text class="font-mono text-row text-foreground">laelaps rc</Text>
      </View>
      <If when={!props.known}>
        <Button testID="ask-add-computer" action="add-computer" class="self-start" label="Add a computer" onPress={() => go({ name: "device", code: "" })} />
      </If>
      <If when={!!props.onCloud}>
        <Button testID="ask-cloud" action="ask-in-cloud" class="self-start" label="Ask in the cloud" onPress={() => props.onCloud?.()} />
      </If>
    </View>
  );
}

/** The conversations about the idea from before this one, each to read where it is. */
function Earlier(props: { all: EarlierOne[] }) {
  const shown = signal(false);
  const open = signal("");
  return (
    <View testID="ask-earlier" class="gap-1 border-b border-border pb-3">
      <Button testID="ask-earlier-show" action="earlier-conversations" variant="ghost" size="sm" class="-ml-3 self-start" label={shown() ? "Hide earlier conversations" : "Earlier conversations"} onPress={() => shown.set(!shown())} />
      <If when={shown()}>
        <Each of={props.all} key={(one) => one.thread_id}>
          {(one) => (
            <View class="gap-3 py-1">
              <View class="flex-row items-center gap-3">
                <View class="flex-1">
                  <Text class="text-row text-foreground truncate max-wide:text-input">{one().title || "A conversation"}</Text>
                  <Meta>{one().created_at_ms ? ago(one().created_at_ms) : "The one before this"}</Meta>
                </View>
                <Button testID={`ask-earlier-${one().thread_id}`} action="open-conversation" about={one().title} size={isWide() ? "sm" : "md"} label={open() === one().thread_id ? "Close" : "Open"} onPress={() => open.set(open() === one().thread_id ? "" : one().thread_id)} />
              </View>
              <If when={open() === one().thread_id}>
                <Before id={untracked(one).thread_id} />
              </If>
            </View>
          )}
        </Each>
      </If>
    </View>
  );
}

/** One of them, to read only: a question goes to the newest. */
function Before(props: { id: string }) {
  const task = followTask(props.id);
  return (
    <View testID="ask-earlier-read" class="gap-4 border-l-2 border-border pl-3">
      <If when={task.state() === "connecting" && task.model().items.length === 0}>
        <Meta>Opening it…</Meta>
      </If>
      <If when={task.state() === "gone"}>
        <Meta>This conversation was deleted.</Meta>
      </If>
      <Transcript items={task.model().items} running={false} agent="Teumi" />
    </View>
  );
}

function Conversation(props: { id: string; cloud: boolean; sent: string; idea: Idea; near: Detours; onChanged: () => Promise<void>; onSay: (words: string) => void; busy: boolean; over: boolean; sentAs: string; onAnswer: (words: string) => void; onAsks: (is: boolean) => void; onWorking: (is: boolean) => void; onLive: (is: boolean) => void; onNew: () => void; onDead: (is: boolean) => void; onEnded: (is: boolean) => void; onCutOff: (words: string) => void; onIdled: (words: string) => void; onForgot: (is: Forgotten | null) => void; onSaid: (all: string[]) => void; wakes: string; onOpen: (is: Open | null) => void; gone: boolean }) {
  const task = followTask(props.id);
  const items = () => task.model().items;
  const questions = () => items().filter((item) => item.kind === "interrupt" && !item.outcome && (item.options ?? []).length > 0);
  const toolOf = (interrupt: Item) => items().find((item) => item.kind === "tool" && item.key === interrupt.toolCallId);
  const started = () => {
    const all = items();
    if (!props.wakes) return all.some((item) => item.kind === "run");
    // Runs from before a computer slept say nothing of the question it wakes for.
    const asked = all.findLastIndex((item) => item.kind === "user");
    return all.some((item, at) => item.kind === "run" && (at > asked || item.status === "running"));
  };
  const running = () => task.model().task !== null && questions().length === 0;
  /** The page is being read after a save. A first page takes its place beside the conversation then, which
   * moves everything here: buttons that show before that slip away under a press. */
  const settling = signal(0);
  /** Asked, and not in the conversation yet. */
  const waiting = () => !!props.sent && !items().some((item) => item.kind === "user" && (props.sentAs ? item.taskId === props.sentAs : item.text === props.sent));
  effect(() => props.onWorking(task.model().task !== null || waiting() || settling() > 0));
  effect(() => props.onLive(task.state() === "live"));
  /** What Teumi asked last, with its answers as buttons, once it is done talking. */
  const back = computed(() => (task.state() !== "live" || props.over || running() || waiting() || settling() > 0 ? { items: items(), answers: [] } : askedBack(items())));
  effect(() => props.onAsks(back().answers.length > 0));
  const note = signal("");
  const stopping = signal(false);

  // The page is read again the moment the agent has saved it.
  const settle = async () => {
    settling.set(untracked(settling) + 1);
    await Promise.race([props.onChanged(), new Promise((done) => setTimeout(done, SETTLE_MS))]);
    settling.set(untracked(settling) - 1);
  };
  const saves = () => items().filter((item) => ideaTool(item)?.writes && item.status === "completed").length;
  let seen = 0;
  effect(() => {
    const now = saves();
    if (now > seen && task.state() === "live") untracked(settle);
    seen = now;
  });
  effect(() => {
    items().length;
    questions().length;
    untracked(props.onNew);
  });
  effect(() => {
    const last = items().filter((item) => item.kind === "run").at(-1);
    props.onDead(task.state() === "gone" || unknownThere(items()));
    props.onEnded(props.cloud && task.model().task === null && last?.status === "error" && failureOf(last, "Teumi").signin);
  });
  // What it is at. While a question of its own waits for the person, it is the person's turn.
  effect(() => {
    const id = task.model().task;
    const asked = items().findLast((item) => item.kind === "user");
    const has = id && asked?.text && task.state() === "live" && questions().length === 0;
    props.onOpen(has ? { words: asked.text!, files: !!asked.files?.length, at: Date.parse(task.model().lastAt ?? "") || Date.now(), stop: () => task.stop(id) } : null);
  });
  const over = () => task.state() === "live" && !props.over && task.model().task === null && !waiting();
  effect(() => props.onCutOff(over() ? cutOffFrom(items()) : ""));
  effect(() => props.onIdled(over() ? idledFrom(items()) : ""));
  effect(() => props.onForgot(over() ? forgottenFrom(items()) : null));
  effect(() => props.onSaid(items().filter((item) => item.kind === "user").map((item) => (item.text ?? "").trim())));
  const stop = async () => {
    const id = task.model().task;
    if (!id || stopping()) return;
    stopping.set(true);
    try {
      await task.stop(id);
      note.set("");
    } catch {
      note.set("Couldn't stop it. Try again.");
    }
    stopping.set(false);
  };
  return (
    <View testID="ask-conversation" class="gap-4">
      <If when={task.state() === "gone"}>
        <Note testID="ask-gone">This conversation was deleted. Your next question starts a new one.</Note>
      </If>
      <Transcript items={back().items} running={running() && started() && !props.gone} agent="Teumi" />
      <If when={back().answers.length > 0}>
        <Answers answers={back().answers} disabled={props.busy} onPick={props.onAnswer} />
      </If>
      <If when={waiting()}>
        <View testID="ask-sent" class="border-l-4 border-attention bg-raised py-3 pl-3 pr-4 max-wide:-mx-4">
          <Text class="text-body font-medium leading-[1.5] text-foreground max-wide:text-input">{props.sent}</Text>
        </View>
      </If>
      <If when={task.model().task !== null && !started() && !props.gone && task.state() === "live"}>
        <View class="flex-row items-center gap-2">
          <Meta testID="ask-starting" class="shrink">{props.wakes ? props.wakes : props.cloud ? "Waking Teumi in the cloud…" : "Starting Teumi on your computer…"}</Meta>
          <Trail />
        </View>
      </If>
      <Each of={questions().slice(0, 1)} key={(item) => item.key}>
        {(item) => {
          const question = untracked(item);
          return (
            <Approval
              threadId={props.id}
              interruptId={question.key}
              title={question.title ?? "Teumi asks"}
              options={question.options ?? []}
              detail={untracked(() => permission(question, toolOf(question), props.idea, props.near))}
              onInstead={props.onSay}
            />
          );
        }}
      </Each>
      <If when={running() && !props.gone}>
        <Button testID="ask-stop" action="stop-teumi" variant="ghost" size="sm" class="self-start" label="Stop" disabled={stopping()} onPress={() => void stop()} />
      </If>
      <If when={note()}>
        <Meta>{note()}</Meta>
      </If>
    </View>
  );
}

/** Whether a cloud computer that has a question since `at` is not there, and had the time to wake for it. */
export function wentAway(computer: Computer | null | undefined, at: number | undefined, now: number): boolean {
  if (!computer?.cloud || computer.away_since === undefined || at === undefined) return false;
  return now - Math.max(Date.parse(computer.away_since) || 0, at) > GONE_MS;
}

/** What was in the box when it went, for when it doesn't go. */
type Boxed = NonNullable<Going["box"]>;
const withFiles = (there: Given[], back: Given[]) => [...back.filter((f) => !there.some((other) => other.id === f.id)), ...there].slice(0, GIVEN_MAX);

/** Whether `words` stand in the conversation since: said once more than when they went. Something said
 * out loud reads there as its own words, so anything that came since is it. */
export function standsNow(then: string[], now: string[], words: string): boolean {
  if (words === SAID) return now.length > then.length;
  const count = (all: string[]) => all.filter((text) => text === words.trim()).length;
  return count(now) > count(then);
}

/** What was asked last, of a computer that came back without the conversation. `anew` when it can only
 * be asked in a new one. */
type Forgotten = { words: string; files: boolean; at: number; anew: boolean };
/** How the hub says that it goes on in the same conversation, with the next message
 * (`SESSION_LOST_MESSAGE` in crates/hub/src/threads/core.rs). */
const GOES_ON = /\blost its record of this (conversation|task)\b/;
/** The question that such a computer refused, or null. */
export function forgottenFrom(items: Item[]): Forgotten | null {
  // A note of the hub's may stand under it.
  const last = items.findLast((item) => item.kind !== "note");
  if (last?.kind !== "run" || !last.key.startsWith("run_failed_")) return null;
  const anew = /^unknown_thread\b/.test(last.message ?? "");
  if (!anew && !GOES_ON.test(last.message ?? "")) return null;
  const asked = items.findLast((item) => item.kind === "user");
  return { words: asked?.text ?? "", files: !!asked?.files?.length, at: Date.parse(last.endedAt ?? "") || 0, anew };
}

/** Whether the conversation's computer knows nothing of it, so that no question can go on with it. */
export function unknownThere(items: Item[]): boolean {
  const ends = items.filter((item) => item.kind === "run");
  // A question that never got to its computer: refused (the hub names that run, machines/driver.rs), or
  // stopped before it was taken (threads/core.rs).
  const never = (run: Item) => run.key.startsWith("run_failed_") || run.message === "cancelled before the runner started the task";
  const last = ends.at(-1);
  // It was started over since, and says so with this code (the runner's server/router.rs).
  const forgotten = !!last && never(last) && /^unknown_thread\b/.test(last.message ?? "");
  return !!last && !GOES_ON.test(last.message ?? "") && (ends.every(never) || forgotten) && items.findLast((item) => item.kind !== "note")?.kind === "run";
}

/** What Teumi says when it can't reach the idea's tools: `NO_TOOLS` in crates/hub/src/ideas/ask.rs. */
const NO_TOOLS = "I couldn't reach your idea just now, so nothing was changed";

/** The question that Teumi answered with only that, or "" when it did not. */
export function cutOffFrom(items: Item[]): string {
  const asked = items.findLastIndex((item) => item.kind === "user");
  const after = items.slice(asked + 1);
  const said = after.filter((item) => item.kind === "text").at(-1)?.text ?? "";
  // Quotes come out straight or curly, and what it saved after all is no such case.
  if (asked < 0 || !said.replace(/\u2019/g, "'").includes(NO_TOOLS)) return "";
  return after.some((item) => ideaTool(item)?.writes && item.status === "completed") ? "" : (items[asked]!.text ?? "");
}

/** What a button said that has Teumi save something: a sketch, the page, side thoughts, thoughts. */
const SAVES = /^(show me( another)?|draft the page for me|write the rest for me|suggest side thoughts|pick out what matters in these notes|pull out what matters from (these files|this file))$/i;

/** What a button asked for when Teumi ended well and saved nothing, or "". It may have asked something
 * first, or somebody said no to it: then nothing is wrong. */
export function idledFrom(items: Item[]): string {
  const asked = items.findLastIndex((item) => item.kind === "user");
  const words = items[asked]?.text?.trim() ?? "";
  if (!SAVES.test(words)) return "";
  const after = items.slice(asked + 1);
  const end = after.filter((item) => item.kind === "run").at(-1);
  // One that stopped itself waits for the person's word, and says why.
  if (end?.status !== "finished" || end.asks) return "";
  if (after.some((item) => item.kind === "interrupt" || (ideaTool(item)?.writes && item.status === "completed"))) return "";
  return after.some((item) => item.kind === "text" && item.text?.includes("?")) ? "" : words;
}

/** A title is Teumi's: one line of it, and no more than a line. */
const lineOf = (title: unknown): string => {
  const said = typeof title === "string" ? title.replace(/[\s\p{C}]+/gu, " ").trim() : "";
  return said.length > 80 ? `${said.slice(0, 80)}…` : said;
};

const writesOver = (tool: Item) => typeof tool.args?.sketch === "string";

/** What a yes means, for the tools of an idea in its own words; for anything else as in a task. The
 * step counts only when it is the one that is asked about: Teumi up to 0.1.18 can give a question the
 * id of an earlier step. */
export function permission(interrupt: Item, step: Item | undefined, idea: Idea, near: Detours = NONE): ApprovalDetail {
  const tool = step?.title === interrupt.title ? step : undefined;
  const ours = tool && ideaTool(tool);
  if (!ours) return detailOf(interrupt, tool, "on your computer");
  if (!ours.writes) return { ask: ours.ask, risk: "It only reads. Nothing changes.", plain: true };
  const { thoughts, body, title } = tool.args ?? {};
  if (ours.what === "a sketch") {
    const said = lineOf(title);
    const message = said ? `“${said}”, a web page to click through.` : undefined;
    if (writesOver(tool)) return { ask: "Let Teumi change this sketch?", message, risk: "Its earlier versions stay. If its link is on, it goes on showing the version you shared, until one of you puts the new one on it.", plain: true };
    return { ask: ours.ask, message, risk: "It changes nothing on the page. Nobody outside can open it until one of you turns on its link.", plain: true };
  }
  // Which detour: the one that is named, or this page itself. One that is not on the page yet has no name here.
  const which = (): string => {
    const id = tool.args?.detour;
    const title = typeof id !== "string" || id === idea.id ? idea.title : near.detours.find((d) => d.id === id)?.title;
    return title ? `“${lineOf(title)}”` : "a side thought";
  };
  if (ours.what === "the side thoughts") {
    const state = tool.args?.state;
    const settles: Record<string, string> = { open: `go on with ${which()}`, dropped: `leave ${which()} as it is`, own: `make ${which()} an idea of its own`, main: `make ${which()} the main idea` };
    if (typeof state === "string") return { ask: `Let Teumi ${Object.hasOwn(settles, state) ? settles[state] : "change the side thoughts"}?`, risk: "No word of either page changes, and you can change it back.", plain: true };
    const about = lineOf(title);
    return { ask: "Let Teumi start a side thought?", message: about ? `“${about}”, on a page of its own.` : undefined, risk: "This page stays as it is.", plain: true };
  }
  if (ours.what === "part of a side thought") {
    const { words, detour } = tool.args ?? {};
    const page = (idea.body ?? "").trimEnd();
    const whole = typeof words === "string" && !/ \[\+\d+ chars\]$/.test(words);
    // From this page itself it goes to the other one, which is not here to compare with.
    const up = typeof detour !== "string" || detour === idea.id;
    const to = up ? near.of?.title : idea.title;
    return {
      ask: `Let Teumi bring this back from ${which()}?`,
      diff: whole && !up ? { path: idea.title, oldText: idea.body ?? "", newText: `${page}${page ? "\n\n" : ""}${words}\n` } : null,
      message: (up || !whole) && typeof words === "string" ? words : undefined,
      risk: `It goes to the end of ${to ? `“${lineOf(to)}”` : "the page it went off from"}, with a link to the side thought. You can undo it there, and the side thought keeps every word.`,
      plain: true,
    };
  }
  if (ours.what !== "the page") {
    const message = Array.isArray(thoughts) ? `${thoughts.length} of them, word for word from the notes.` : undefined;
    return { ask: ours.ask, message, risk: "You can delete any of them after.", plain: true };
  }
  // Teumi cuts a long text, and says so at its end: half a page would read as if the rest was deleted.
  const whole = typeof body === "string" && !/ \[\+\d+ chars\]$/.test(body);
  return {
    ask: ours.ask,
    plain: true,
    message: typeof title === "string" && title.trim() !== idea.title ? `And its title, to “${title.trim()}”.` : undefined,
    diff: whole ? { path: idea.title, oldText: idea.body ?? "", newText: body } : null,
    risk: `${whole ? "" : "You see the new page once it's saved. "}The page as it was stays in Earlier wordings.`,
  };
}
