// Ask Teumi (standard §7, IDEA-005): the conversation about an idea, beside its page. The questions
// go to one task, on the person's own computer or in the cloud (IDEA-035, CloudSetup.tsx); its
// answers, its steps and what it wants to be allowed show here, so nobody has to open the task.

import { cleanup, effect, platform, safeArea, Scroll, signal, Text, untracked, View } from "nsh";
import { Input } from "nsh/base";
import { offer } from "../actions";
import { Button, IconButton, isWide, Meta, Note } from "../components";
import { StatusDot, Trail } from "../components/Status";
import { Transcript } from "../components/Transcript";
import { keyLabel, roomForPanel } from "../config/ui";
import { type Detours, NONE } from "../detours";
import { followTask } from "../follow";
import { ApiError } from "../hub";
import { type AskAt, askFailure, askIdea, type AskState, askState, CLOUD, type Given, GIVEN_MAX, givenFiles, goingNow, type Idea, keepGiven, keepNext, keepQuestion, keptNext, newKey, type Question, setGoing, typedQuestion } from "../ideas";
import { go, isAdmin } from "../store";
import { failureOf, ideaTool, type Item } from "../transcript";
import { Approval, type ApprovalDetail, detailOf } from "./Approval";
import { CloudSetup } from "./CloudSetup";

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
  const kept = keptNext(props.idea.id);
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
  /** Where a new conversation goes: "cloud", a computer's id, or "" for the hub's own choice. */
  const place = signal(kept.place);
  /** The cloud computer that a new one takes the place of: its sign-in ended, or it is out of date. */
  const replaces = signal(kept.replaces);
  /** The workspace whose sign-in a new cloud computer copies, once one is there. */
  const loginFrom = signal("");
  /** The hub said that the sign-in it had is gone. */
  const signedOut = signal(false);
  /** The conversation in the cloud stopped because its sign-in ended. */
  const ended = signal(false);
  /** What was picked counts for a new conversation. */
  const picked = () => (!thread() || lost() ? place() : "");
  const mineOnline = () => (state()?.computers ?? []).filter((c) => c.presence === "online");
  /** The computer the next question goes to is the one in the cloud. */
  const inCloud = () => {
    if (picked()) return place() === CLOUD;
    return state()?.computer ? !!state()!.computer!.cloud : !!state()?.cloud && mineOnline().length === 0;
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
  const where = (): AskAt | undefined => {
    if (inCloud()) return { machine_id: CLOUD, ...(loginFrom() ? { login_from: loginFrom() } : {}), ...(replaces() ? { replaces: replaces() } : {}) };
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

  const send = () => {
    const question = text().trim();
    const ids = files().map((f) => f.id);
    return question ? put({ text: question, ...(ids.length > 0 ? { files: ids } : {}) }, question) : undefined;
  };
  /** `shown` is how it reads in the conversation. */
  const put = async (what: Question, shown: string) => {
    if (busy()) return false;
    // The same question after a lost answer is the same question.
    const same = JSON.stringify([what, fresh || dead, place()]);
    if (same !== asked) key = newKey();
    asked = same;
    keepNext(props.idea.id, { key, asked });
    busy.set(true);
    const cloud = inCloud();
    let end = (_with: { error: unknown } | null) => {};
    setGoing(props.idea.id, { shown, cloud, end: new Promise((done) => (end = done)) });
    const over = (failed: { error: unknown } | null = null) => {
      setGoing(props.idea.id, null);
      end(failed);
    };
    note.set(unmade() ? "Starting your cloud computer. The first time takes about half a minute." : "");
    const before = fresh || dead || lost() ? null : thread();
    try {
      const answer = await askIdea(props.idea.id, what, key, fresh || dead, where());
      keepNext(props.idea.id, { key: "", asked: "" });
      if (!alive) {
        // It went, and the page was left meanwhile: nothing of it waits for the next visit.
        keepNext(props.idea.id, { fresh: false, replaces: "" });
        if (typedQuestion(props.idea.id).trim() === shown) keepQuestion(props.idea.id, "");
        if ("text" in what) keepGiven(props.idea.id, givenFiles(props.idea.id).filter((f) => !what.files?.includes(f.id)));
        over();
        return true;
      }
      asked = "";
      fresh = false;
      dead = false;
      signedOut.set(false);
      replaces.set("");
      loginFrom.set("");
      place.set("");
      note.set("");
      sent.set(shown);
      if (text().trim() === shown) text.set("");
      if ("text" in what) files.set(files().filter((f) => !what.files?.includes(f.id)));
      const now = state();
      state.set({ thread_id: answer.thread_id, computer: answer.computer, computers: now?.computers ?? [answer.computer], cloud: answer.computer.cloud ? answer.computer.id : now?.cloud });
      if (before && answer.thread_id !== before) note.set("Teumi started over, so this is a new conversation. The earlier one is in your tasks.");
      if (answer.computer.presence !== "online") note.set(`${answer.computer.name} is not connected. Teumi answers when it is.`);
      down();
      // Not busy any more, the next one in line goes out at once: all of this one is over before that.
      over();
      busy.set(false);
      return true;
    } catch (error) {
      over({ error });
      if (alive) refused(error, cloud);
      void look();
    }
    busy.set(false);
    return false;
  };
  /** Why a question did not go, and the way on where there is one. */
  const refused = (error: unknown, cloud: boolean) => {
    note.set(askFailure(error, cloud));
    // What was pressed meanwhile counted on this one.
    const next = untracked(handed);
    if (next && next.idea === props.idea.id && ("say" in next || "split" in next)) handed.set(null);
    if (!cloud || !(error instanceof ApiError)) return;
    if (["no_sign_in", "invalid_state"].includes(error.code)) signedOut.set(true);
    if (["no_agent", "old_runner", "old_agent"].includes(error.code)) renew();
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
        if (text().trim() === before.shown) text.set("");
        files.set(givenFiles(props.idea.id));
      }
      await look();
      if (!alive) return;
      note.set("");
      if (failed) {
        sent.set("");
        refused(failed.error, before.cloud);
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
    place.set(at || (now.computer?.cloud ? CLOUD : ""));
    fresh = true;
    ended.set(false);
    sent.set("");
    note.set("");
    state.set({ ...now, thread_id: null });
  };
  /** A new cloud computer in place of the one there is, and with it a new conversation. */
  const renew = () => {
    const said = note();
    replaces.set(state()?.cloud ?? "");
    startOver(CLOUD);
    note.set(said);
  };
  effect(() => {
    const now = handed();
    // What is sent at once waits until it is known where it can go, and for the question before it.
    if (!now || now.idea !== props.idea.id || (("say" in now || "split" in now) && (!state() || busy()))) return;
    untracked(() => {
      handed.set(null);
      if ("about" in now) text.set(`${text().trim() ? `${text().trimEnd()}\n` : ""}About “${now.about}”: `);
      else if ("file" in now) give(now.file);
      else if (nowhere()) note.set(`Pick where Teumi should answer first, then press ${"say" in now ? now.say : "Split into thoughts"} again.`);
      else if ("say" in now) void put({ text: now.say }, now.say);
      else void put({ split: now.split }, "Split this talk into thoughts");
    });
  });
  /** The computer the header names, and whether it can answer. */
  const at = () => {
    if (inCloud()) return { name: "in the cloud", online: !unmade() };
    const c = state()?.computers.find((each) => each.id === picked()) ?? state()?.computer ?? (thread() ? undefined : mineOnline()[0]);
    return c ? { name: `on ${c.name}`, online: c.presence === "online" } : null;
  };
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
        <If when={!!at()}>
          <View class="flex-1 flex-row items-center gap-1">
            <StatusDot testID="ask-computer" status={at()!.online ? "online" : "offline"} label={at()!.online ? "Connected" : "Not connected"} />
            <Meta class="flex-1 truncate">{at()!.name}</Meta>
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
          <If when={!thread() && !nowhere() && !!state()}>
            <Note testID="ask-empty">
              {`Ask about the page, have it changed, or think out loud. Teumi has the page and its talks. ${inCloud() ? "In the cloud it changes the page without asking first, and Undo takes that back." : "It asks you before it changes anything, unless you told it not to on that computer."}`}
            </Note>
          </If>
          <If when={!thread() && !!state() && isAdmin() && choices().length > 0}>
            <Places computers={choices()} picked={inCloud() ? CLOUD : place() || (state()?.computer?.id ?? mineOnline()[0]?.id ?? "")} onPick={(id) => place.set(id)} />
          </If>
          <If when={!!state() && unmade()}>
            <CloudSetup idea={props.idea.id} again={!!replaces() || signedOut()} made={state()?.cloud} onReady={(id) => loginFrom.set(id)} />
          </If>
          <If when={!thread() && nowhere() && !inCloud()}>
            <NoComputer known={(state()?.computers.length ?? 0) > 0} onCloud={isAdmin() ? () => place.set(CLOUD) : undefined} />
          </If>
          <Each of={thread() ? [thread()!] : []} key={(id) => id}>
            {(id) => <Conversation id={id()} cloud={inCloud()} sent={sent()} idea={props.idea} near={props.near} onChanged={props.onChanged} onSay={(words) => void instead(words)} onNew={down} onDead={(is) => (dead = is)} onEnded={(is) => ended.set(is)} />}
          </Each>
          <If when={lost()}>
            <View testID="ask-lost" class="gap-2">
              <Note>Teumi can't go on with this conversation, because the computer it was on is gone or was started over. You can still read it here. Your next question starts a new one.</Note>
              <Button testID="ask-lost-new" size={isWide() ? "sm" : "md"} class="self-start" label="Start a new conversation" onPress={() => startOver()} />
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

/** Who answers a new conversation, when there is a choice. */
function Places(props: { computers: { id: string; name: string; presence: string }[]; picked: string; onPick: (id: string) => void }) {
  return (
    <View class="gap-2">
      <Text class="text-meta font-medium text-muted-foreground">Teumi answers from</Text>
      <View testID="ask-places" role="radiogroup" accessibilityLabel="Teumi answers from" class="flex-row flex-wrap gap-2">
        <Each of={[...props.computers, { id: CLOUD, name: "The cloud", presence: "online" }]} key={(c) => c.id}>
          {(c) => (
            <Button
              testID={`ask-place-${c().id}`}
              action="answer-from"
              about={c().name}
              size={isWide() ? "sm" : "md"}
              label={c().presence === "online" ? c().name : `${c().name}, not connected`}
              variant={props.picked === c().id ? "primary" : "secondary"}
              selected={props.picked === c().id}
              onPress={() => props.onPick(c().id)}
            />
          )}
        </Each>
      </View>
    </View>
  );
}

/** The two steps to a computer that can answer, or the cloud. */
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
        <View class="gap-2 border-t border-border pt-3">
          <Text class="text-row leading-[1.45] text-muted-foreground">Or with your computer off, from a phone too:</Text>
          <Button testID="ask-cloud" action="ask-in-cloud" class="self-start" label="Ask in the cloud" onPress={() => props.onCloud?.()} />
        </View>
      </If>
    </View>
  );
}

function Conversation(props: { id: string; cloud: boolean; sent: string; idea: Idea; near: Detours; onChanged: () => void; onSay: (words: string) => void; onNew: () => void; onDead: (is: boolean) => void; onEnded: (is: boolean) => void }) {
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
    const last = items().filter((item) => item.kind === "run").at(-1);
    props.onDead(task.state() === "gone" || unknownThere(items()));
    props.onEnded(props.cloud && task.model().task === null && last?.status === "error" && failureOf(last, "Teumi").signin);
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
        <View class="flex-row items-center gap-2">
          <Meta testID="ask-starting" class="shrink">{props.cloud ? "Waking Teumi in the cloud…" : "Starting Teumi on your computer…"}</Meta>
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
      <If when={running()}>
        <Button testID="ask-stop" action="stop-teumi" variant="ghost" size="sm" class="self-start" label="Stop" disabled={stopping()} onPress={() => void stop()} />
      </If>
      <If when={note()}>
        <Meta>{note()}</Meta>
      </If>
    </View>
  );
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
  return !!last && (ends.every(never) || forgotten) && items.at(-1)?.kind === "run";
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
