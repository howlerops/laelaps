// Ask Teumi (standard §7, IDEA-005): the conversation about an idea, beside its page. The questions
// go to one task on the person's own computer; its answers, its steps and what it wants to be
// allowed show here, so nobody has to open the task.

import { cleanup, effect, platform, safeArea, Scroll, signal, Text, untracked, View } from "nsh";
import { Input } from "nsh/base";
import { offer } from "../actions";
import { Button, IconButton, isWide, Meta, Note } from "../components";
import { StatusDot } from "../components/Status";
import { Transcript } from "../components/Transcript";
import { keyLabel, roomForPanel } from "../config/ui";
import { type Detours, NONE } from "../detours";
import { followTask } from "../follow";
import { ApiError } from "../hub";
import { askFailure, askIdea, type AskState, askState, type Given, GIVEN_MAX, givenFiles, type Idea, keepGiven, keepQuestion, newKey, type Question, typedQuestion } from "../ideas";
import { go } from "../store";
import { ideaTool, type Item } from "../transcript";
import { Approval, type ApprovalDetail, detailOf } from "./Approval";

const POLL_MS = 5000;

/** Sends the question while its box has the focus: the idea's screen owns the Send key, for its own
 * page and for this. */
let sendFocused: (() => void) | null = null;
export const sendQuestion = (): boolean => {
  sendFocused?.();
  return sendFocused !== null;
};

/** Handed over from the page: words or a file to ask about, words to send as they are, or a talk to split. The conversation takes it up as
 * soon as it is there. */
export type Hand = { about: string } | { file: Given } | { say: string } | { split: string };
export type Handed = Hand & { idea: string };
export const handed = signal<Handed | null>(null);

export function Ask(props: { idea: Idea; near: Detours; onChanged: () => void }) {
  const state = signal<AskState | null>(null);
  const text = signal(typedQuestion(props.idea.id));
  effect(() => keepQuestion(props.idea.id, text()));
  const files = signal(givenFiles(props.idea.id));
  effect(() => keepGiven(props.idea.id, files()));
  const note = signal("");
  const busy = signal(false);
  /** What was sent, until it shows in the conversation. */
  const sent = signal("");
  let key = newKey();
  let asked = "";
  let fresh = false;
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
      if (fresh) now.thread_id = null;
      if (JSON.stringify(had) !== JSON.stringify(now)) state.set(now);
    } catch (error) {
      if (alive && !untracked(state) && !(error instanceof ApiError && error.status === 401)) note.set(askFailure(error));
    }
  };
  void look();
  const timer = setInterval(() => void look(), POLL_MS);
  cleanup(() => clearInterval(timer));

  const online = () => state()?.computer?.presence === "online";
  const thread = () => state()?.thread_id ?? null;
  /** Nothing can answer: no conversation yet, and no computer to have one on. */
  const nowhere = () => !!state() && !thread() && !online();
  const down = () => scroller?.scrollTo?.({ y: 1e7, animated: true });

  const send = () => {
    const question = text().trim();
    const ids = files().map((f) => f.id);
    return question ? put({ text: question, ...(ids.length > 0 ? { files: ids } : {}) }, question) : undefined;
  };
  /** `shown` is how it reads in the conversation. */
  const put = async (what: Question, shown: string) => {
    if (busy()) return false;
    // The same question after a lost answer is the same question.
    const same = JSON.stringify([what, fresh || dead]);
    if (same !== asked) key = newKey();
    asked = same;
    busy.set(true);
    note.set("");
    try {
      const answer = await askIdea(props.idea.id, what, key, fresh || dead);
      if (!alive) return true;
      asked = "";
      fresh = false;
      dead = false;
      sent.set(shown);
      if (text().trim() === shown) text.set("");
      if ("text" in what) files.set(files().filter((f) => !what.files?.includes(f.id)));
      const now = state();
      state.set({ thread_id: answer.thread_id, computer: answer.computer, computers: now?.computers ?? [answer.computer] });
      if (answer.computer.presence !== "online") note.set(`${answer.computer.name} is not connected. Teumi answers when it is.`);
      down();
      busy.set(false);
      return true;
    } catch (error) {
      if (alive) note.set(askFailure(error));
      void look();
    }
    busy.set(false);
    return false;
  };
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
  const startOver = () => {
    const now = state();
    if (!now) return;
    fresh = true;
    sent.set("");
    note.set("");
    state.set({ ...now, thread_id: null });
  };
  effect(() => {
    const now = handed();
    // What is sent at once waits until it is known where it can go.
    if (!now || now.idea !== props.idea.id || (("say" in now || "split" in now) && !state())) return;
    untracked(() => {
      handed.set(null);
      if ("about" in now) text.set(`${text().trim() ? `${text().trimEnd()}\n` : ""}About “${now.about}”: `);
      else if ("file" in now) give(now.file);
      else if (nowhere()) note.set(`Connect your computer first, then press ${"say" in now ? now.say : "Split into thoughts"} again.`);
      else if ("say" in now) void put({ text: now.say }, now.say);
      else void put({ split: now.split }, "Split this talk into thoughts");
    });
  });
  const mine = () => void send();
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
        <If when={!!state()?.computer}>
          <View class="flex-1 flex-row items-center gap-1">
            <StatusDot testID="ask-computer" status={online() ? "online" : "offline"} label={online() ? "Connected" : "Not connected"} />
            <Meta class="flex-1 truncate">{`on ${state()!.computer!.name}`}</Meta>
          </View>
        </If>
        <If when={!state()?.computer}>
          <View class="flex-1" />
        </If>
        <If when={!!thread()}>
          <Button testID="ask-fresh" action="start-over" variant="ghost" size="sm" label="Start over" onPress={startOver} />
        </If>
      </View>
      <Scroll testID="ask-scroll" class="flex-1" ref={(r: unknown) => (scroller = r as typeof scroller)}>
        <View class="gap-4 p-4">
          <If when={!thread() && !nowhere() && !!state()}>
            <Note testID="ask-empty">Ask about the page, have it changed, or think out loud. Teumi has the page and its talks. It asks you before it changes anything, unless you told it not to on that computer.</Note>
          </If>
          <If when={nowhere()}>
            <NoComputer known={(state()?.computers.length ?? 0) > 0} />
          </If>
          <Each of={thread() ? [thread()!] : []} key={(id) => id}>
            {(id) => <Conversation id={id()} sent={sent()} idea={props.idea} near={props.near} onChanged={props.onChanged} onSay={(words) => void instead(words)} onNew={down} onDead={(is) => (dead = is)} />}
          </Each>
        </View>
      </Scroll>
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
              placeholder={files().length === 0 ? "Ask about this idea" : files().length === 1 ? "What do you want to know from this file?" : "What do you want to know from these files?"}
              accessibilityLabel="Ask about this idea"
              class="max-h-40 min-h-6 flex-1 text-body leading-[1.5] text-foreground placeholder:text-muted-foreground max-wide:text-input"
            />
          </View>
          <View class="flex-row items-center gap-1">
            <View class="flex-1" />
            <If when={platform.desktop}>
              <Text class="font-mono text-label text-muted-foreground">{`${keyLabel("session.send")} to send`}</Text>
            </If>
            <Button testID="ask-send" action="send-question" variant="primary" size={isWide() ? "sm" : "md"} label="Ask" disabled={busy() || !text().trim() || nowhere()} onPress={() => void send()} />
          </View>
        </View>
        <If when={note()}>
          <Meta testID="ask-note" class="px-1">
            {note()}
          </Meta>
        </If>
      </View>
    </View>
  );
}

/** The two steps to a computer that can answer. */
function NoComputer(props: { known: boolean }) {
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
    </View>
  );
}

function Conversation(props: { id: string; sent: string; idea: Idea; near: Detours; onChanged: () => void; onSay: (words: string) => void; onNew: () => void; onDead: (is: boolean) => void }) {
  const task = followTask(props.id);
  const items = () => task.model().items;
  const questions = () => items().filter((item) => item.kind === "interrupt" && !item.outcome && (item.options ?? []).length > 0);
  const toolOf = (interrupt: Item) => items().find((item) => item.kind === "tool" && item.key === interrupt.toolCallId);
  const started = () => items().some((item) => item.kind === "run");
  const running = () => task.model().task !== null && questions().length === 0;
  /** Asked, and not in the conversation yet. */
  const waiting = () => !!props.sent && !items().some((item) => item.kind === "user" && item.text === props.sent);
  const note = signal("");
  const stopping = signal(false);

  // The page is read again the moment the agent has saved it.
  const saves = () => items().filter((item) => ideaTool(item)?.writes && item.status === "completed").length;
  let seen = 0;
  effect(() => {
    const now = saves();
    if (now > seen && task.state() === "live") untracked(props.onChanged);
    seen = now;
  });
  effect(() => {
    items().length;
    questions().length;
    untracked(props.onNew);
  });
  effect(() => {
    const ends = items().filter((item) => item.kind === "run");
    // A question that never got to its computer, which then knows nothing of the conversation: refused
    // (the hub names that run, machines/driver.rs), or stopped before it was taken (threads/core.rs).
    const never = (run: Item) => run.key.startsWith("run_failed_") || run.message === "cancelled before the runner started the task";
    props.onDead(ends.length > 0 && ends.every(never) && items().at(-1)?.kind === "run");
  });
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
      <Transcript items={items()} running={running() && started()} agent="Teumi" />
      <If when={waiting()}>
        <View testID="ask-sent" class="border-l-4 border-attention bg-raised py-3 pl-3 pr-4 max-wide:-mx-4">
          <Text class="text-body font-medium leading-[1.5] text-foreground max-wide:text-input">{props.sent}</Text>
        </View>
      </If>
      <If when={task.model().task !== null && !started() && task.state() === "live"}>
        <Meta testID="ask-starting">Starting Teumi on your computer…</Meta>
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
      <If when={running()}>
        <Button testID="ask-stop" action="stop-teumi" variant="ghost" size="sm" class="self-start" label="Stop" disabled={stopping()} onPress={() => void stop()} />
      </If>
      <If when={note()}>
        <Meta>{note()}</Meta>
      </If>
    </View>
  );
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
    if (writesOver(tool)) return { ask: "Let Teumi change this sketch?", message, risk: "Its earlier versions stay. If its link is on, whoever has the link sees the new one straight away.", plain: true };
    return { ask: ours.ask, message, risk: "It changes nothing on the page. Nobody outside can open it until one of you turns on its link.", plain: true };
  }
  // Which detour: the one that is named, or this page itself. One that is not on the page yet has no name here.
  const which = (): string => {
    const id = tool.args?.detour;
    const title = typeof id !== "string" || id === idea.id ? idea.title : near.detours.find((d) => d.id === id)?.title;
    return title ? `“${lineOf(title)}”` : "a detour";
  };
  if (ours.what === "the detours") {
    const state = tool.args?.state;
    const settles: Record<string, string> = { open: `go on with ${which()}`, dropped: `leave ${which()} as it is`, own: `make ${which()} an idea of its own`, main: `make ${which()} the main idea` };
    if (typeof state === "string") return { ask: `Let Teumi ${Object.hasOwn(settles, state) ? settles[state] : "change the detours"}?`, risk: "No word of either page changes, and you can change it back.", plain: true };
    const about = lineOf(title);
    return { ask: "Let Teumi start a detour?", message: about ? `“${about}”, on a page of its own.` : undefined, risk: "This page stays as it is.", plain: true };
  }
  if (ours.what === "part of a detour") {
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
      risk: `It goes to the end of ${to ? `“${lineOf(to)}”` : "the page it went off from"}, with a link to the detour. You can undo it there, and the detour keeps every word.`,
      plain: true,
    };
  }
  if (ours.what !== "the page") {
    const message = Array.isArray(thoughts) ? `${thoughts.length} of them, word for word from the talk.` : undefined;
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
