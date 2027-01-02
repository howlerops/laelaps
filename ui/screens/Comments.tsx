// Comments on an idea's page (standard §7, IDEA-046): on words that a person selects or a paragraph they
// press, or on all of it. Under the page they stand with what was answered, and with the changes that
// somebody suggested, which wait there for a yes. Nothing goes to Teumi until a person sends it.

import { cleanup, computed, effect, safeArea, Scroll, signal, Text, untracked, View } from "nsh";
import { Checkbox, Input, TextView } from "nsh/base";
import { Button, isWide, Meta, Note, SectionLabel, toast } from "../components";
import { focused } from "../config/ui";
import { acceptChange, addComment, canGo, type Comment, commentFailure, isMine, isNew, isOpen, listComments, readable, SEND_MAX, settleComment, short, stands, suggests, type Thread, threadsOf, WORDS_MAX } from "../comments";
import { ago, type Idea, nameOf, newKey, whoOf } from "../ideas";
import { inParts, marked, partOf, place, type Spot, spotOf, toChange, WHOLE } from "../places";
import { LOOK_OVER } from "../next";
import { ApiError } from "../hub";
import { mayWrite } from "../store";
import { wordDiff } from "../wordDiff";
import type { Hand } from "./Ask";
import { LOOK, openLink } from "./Idea";
import { Changed, unmarked } from "./Wordings";

const size = () => (isWide() ? "sm" : "md");
const BOX = "rounded-md border border-raised bg-raised px-3 py-2 text-body leading-[1.5] text-foreground placeholder:text-muted-foreground focus:border-border-strong max-wide:text-input";
const TICK = "size-5 items-center justify-center rounded-sm border border-border-strong bg-raised checked:border-foreground checked:bg-foreground";

/** So long the bar stays after the words on the page aren't selected any more. */
const LINGER_MS = 1000;

/** What is typed and not sent yet, while the app is open: a phone leaves the page for the conversation. */
const typed = new Map<string, string>();
/** Answers that are being written, by the comment they are for. */
const answers = signal<Record<string, { idea: string; words: string } | undefined>>({});
const keepAnswer = (to: string, now?: { idea: string; words: string }) => answers.set({ ...untracked(answers), [to]: now });
const keep = (key: string, words: string) => void (words ? typed.set(key, words) : typed.delete(key));

/** Sends the comment that is being written: the idea's screen owns the Send key. */
let sendTyped: (() => void) | null = null;
export const sendComment = (): boolean => {
  sendTyped?.();
  return sendTyped !== null;
};
/** While one of its boxes has the focus the key sends this, and else what the page has for it. */
const sendWith = (go: () => void) => {
  const off = () => {
    if (sendTyped === go) sendTyped = null;
  };
  cleanup(off);
  return { onFocusIn: () => void (sendTyped = go), onFocusOut: off };
};

type Writing = { kind: "comment" | "change"; on: Spot };
const goThrough = (some: Thread[]): Hand => ({ say: some.length === 1 ? "Go through this comment" : `Go through these ${some.length} comments`, comments: some.map((t) => t.first.id) });
const about = (c: Comment) => `“${short(readable(c.words || c.change || c.quote), 60)}”`;

/** The page with its comments: `words` is the page as it reads, `list` what stands under it, and `bar` what
 * stays in sight at the bottom while somebody picks words, writes, or has one comment open. */
export function pageComments(props: {
  idea: string;
  text: () => string;
  comments: () => Comment[];
  /** They were read: what isn't among them is gone. */
  known: () => boolean;
  /** Comments changed here: read them again. */
  onChanged: () => Promise<unknown>;
  /** A suggested change is on the page. */
  onPage: (idea: Idea) => void;
  hand: (hand: Hand) => void;
  /** Asks, and deletes a comment with its answers. */
  onDelete: (c: Comment) => void;
}) {
  const threads = computed(() => threadsOf(props.comments()));
  /** What somebody settled while I answer it stays where I write. */
  const open = () => threads().filter((t) => isOpen(t) || !!answers()[t.first.id]);
  const over = () => threads().filter((t) => !isOpen(t) && !answers()[t.first.id]);
  /** An answer whose comment was deleted meanwhile. */
  const stranded = () => {
    if (!props.known()) return undefined;
    return Object.entries(answers()).find(([to, said]) => said?.idea === props.idea && said.words.trim() && !threads().some((t) => t.first.id === to));
  };
  /** Words picked on the page, and whether a press picks a paragraph. */
  const picked = signal<Spot | null>(null);
  const picking = signal(false);
  const writing = signal<Writing | null>(null);
  /** The comment whose words were pressed. */
  const shown = signal("");
  const one = () => threads().find((t) => t.first.id === shown());
  let view: { clearSelection?: () => void } | undefined;
  const close = () => {
    picked.set(null);
    picking.set(false);
    writing.set(null);
    shown.set("");
    view?.clearSelection?.();
  };
  const write = (kind: Writing["kind"], on: Spot) => {
    shown.set("");
    writing.set({ kind, on: kind === "change" ? toChange(untracked(props.text), on) : on });
  };
  const note = signal("");
  const begin = () => {
    close();
    note.set("");
    picking.set(true);
  };
  /** What to send, when the person in front of it picks: all that Teumi hasn't heard of. */
  const fresh = () => open().filter((t) => canGo(t) && isNew(t));
  const able = () => open().filter(canGo);
  /** Comments a person took out of what goes, and put into it; null while nobody picks. */
  const sending = signal<Record<string, boolean> | null>(null);
  const goes = (t: Thread) => sending()?.[t.first.id] ?? isNew(t);
  const chosen = () => (sending() ? able().filter(goes) : fresh()).slice(0, SEND_MAX);
  const send = () => {
    const some = chosen();
    if (some.length === 0) return;
    sending.set(null);
    close();
    props.hand(goThrough(some));
  };
  // Comments come and go while the page is open; marks follow the words that they are on.
  const page = computed(() => {
    const text = props.text();
    if (picking()) return inParts(text, picked());
    const marks = open().flatMap(({ first, answers }) =>
      [first, ...answers.filter((c) => suggests(c) && c.state === "open")].flatMap((c) => {
        const at = place(text, c);
        return typeof at === "string" ? [] : [{ id: first.id, at, title: `${nameOf(first.by)}: ${first.words || "suggests a change"}`.slice(0, 140) }];
      }),
    );
    return marked(text, marks);
  });
  const pressed = (url: string) => {
    if (url.startsWith("#part-")) {
      const part = partOf(untracked(props.text), url);
      if (untracked(writing)) return;
      note.set(part ? "" : "That part can't be picked. Comment on all of the page, and say which part you mean.");
      if (part) picked.set(part);
    } else if (url.startsWith("#comment-")) {
      // What is being written stays.
      if (untracked(writing)) return;
      close();
      shown.set(url.slice("#comment-".length));
    } else openLink(url);
  };
  // A press on the bar takes the selection away first: what was picked stays for that press.
  let going: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(going));
  const selected = (e: { text: string; start?: number | null; dragging?: boolean }) => {
    if (e.dragging || untracked(writing) || untracked(picking) || !untracked(mayWrite)) return;
    clearTimeout(going);
    const spot = e.text.trim() ? spotOf(untracked(props.text), e.text, e.start) : null;
    if (!spot) return void (going = setTimeout(() => untracked(() => !picking() && !writing() && picked.set(null)), LINGER_MS));
    picked.set(spot);
    shown.set("");
  };

  const words = () => (
    <View testID="idea-text">
      <TextView
        ref={view as never}
        document={page()}
        selectable={!picking()}
        onSelectionChange={selected}
        onLinkPress={(e: { url: string }) => pressed(e.url)}
        class={LOOK.class}
        classes={{ ...LOOK.classes, link: picking() ? "text-foreground no-underline" : LOOK.classes.link, highlight: picking() ? "bg-link/25 text-foreground no-underline" : "bg-attention-bg text-foreground no-underline" }}
      />
    </View>
  );

  const list = () => (
    <If when={threads().length > 0 || !!stranded()}>
      <View testID="idea-comments" class="gap-4 border-t border-border pt-5">
        <SectionLabel>{open().length > 0 ? `Comments · ${open().length}` : "Comments"}</SectionLabel>
        <If when={mayWrite() && (fresh().length > 0 || !!sending())}>
          <View class="gap-1.5">
            <View class="flex-row flex-wrap items-center gap-2">
              <Button
                testID="comments-send"
                action="send-comments"
                variant="primary"
                size={size()}
                label={chosen().length === 0 ? "Send to Teumi" : `Send ${chosen().length === 1 ? "1 comment" : `${chosen().length} comments`} to Teumi`}
                disabled={chosen().length === 0}
                onPress={send}
              />
              <If when={!!sending() || able().length > 1}>
                <Button testID="comments-pick" action="pick-comments" variant="ghost" size={size()} label={sending() ? "Cancel" : "Pick which"} onPress={() => sending.set(sending() ? null : {})} />
              </If>
            </View>
            <Meta testID="comments-send-note">{chosen().some((t) => !isMine(t.first)) ? "It answers under each one. This uses your own AI plan, for the others' comments too." : "It answers under each one, and its changes wait for your yes."}</Meta>
          </View>
        </If>
        <If when={!!stranded()}>
          <View testID="answer-stranded" class="gap-2 rounded-md bg-card p-4">
            <Meta>Somebody deleted the comment that you were answering. This is what you wrote:</Meta>
            <Text class="text-body leading-[1.5] text-foreground max-wide:text-input">{stranded()?.[1]?.words ?? ""}</Text>
            <View class="-ml-3 flex-row flex-wrap items-center gap-x-1 max-wide:-ml-4">
              <Button
                testID="answer-comment-on"
                action="comment-with-answer"
                variant="ghost"
                size={size()}
                label="Make it a comment"
                onPress={() => {
                  const [to, said] = stranded()!;
                  keep(`comment ${props.idea} `, said!.words);
                  keepAnswer(to);
                  close();
                  write("comment", WHOLE);
                }}
              />
              <Button testID="answer-drop" action="stop-answer" variant="ghost" size={size()} label="Drop it" onPress={() => keepAnswer(stranded()![0])} />
            </View>
          </View>
        </If>
        <Each of={open()} key={(t) => t.first.id}>
          {(t) => (
            <View class="flex-row items-start gap-3">
              <If when={!!sending() && canGo(t())}>
                <Checkbox
                  testID={`comment-goes-${t().first.id}`}
                  accessibilityLabel={`Send ${about(t().first)}`}
                  hitSlop={12}
                  checked={goes(t())}
                  onChange={(e: { checked: boolean }) => sending.set({ ...sending(), [t().first.id]: e.checked })}
                  indicatorClass={TICK}
                  indicator={<Text class="text-label font-semibold text-background">{goes(t()) ? "✓" : ""}</Text>}
                />
              </If>
              <View class="flex-1">
                <One {...parts} thread={t()} />
              </View>
            </View>
          )}
        </Each>
        <If when={over().length > 0}>
          <Settled {...parts} threads={over()} />
        </If>
      </View>
    </If>
  );
  const parts = {
    idea: props.idea,
    text: props.text,
    onChanged: props.onChanged,
    onPage: props.onPage,
    hand: (hand: Hand) => (close(), props.hand(hand)),
    onDelete: props.onDelete,
  };

  /** Something stands at the bottom, where the way to the conversation is otherwise. */
  const busy = () => !!writing() || !!picked() || picking() || !!one();
  const bar = () => (
    <If when={busy()}>
      <View testID="comment-bar" class="gap-2 border-t border-border bg-card px-4 pt-3" style={{ paddingBottom: 12 + (isWide() ? 0 : safeArea().bottom) }}>
        <If when={!!writing()}>
          <Write
            idea={props.idea}
            writing={writing()!}
            onClose={close}
            onSaid={() => (close(), void props.onChanged())}
            onDraft={(on, why) => (close(), props.hand({ say: `Suggest better words for the part I picked${why ? `: ${why}` : ""}`, draft: "change", quote: on.quote }))}
          />
        </If>
        <If when={!writing() && !!one()}>
          <Scroll class="max-h-80">
            <One {...parts} thread={one()!} bar />
          </Scroll>
          <Button testID="comment-close" action="close-comment" variant="ghost" size={size()} class="self-end" label="Close" onPress={close} />
        </If>
        <If when={!writing() && !one()}>
          <If when={!!picked()}>
            <Meta testID="comment-picked">{`“${short(readable(picked()?.quote ?? ""))}”`}</Meta>
          </If>
          <If when={!picked()}>
            <Meta testID="comment-hint">{note() || "Press a part of the page to pick it."}</Meta>
          </If>
          <View class="flex-row flex-wrap items-center gap-2">
            <If when={!!picked()}>
              <Button testID="comment-on" action="comment-words" variant="primary" size={size()} label="Comment" onPress={() => write("comment", picked()!)} />
              <Button testID="comment-change" action="suggest-words" size={size()} label="Suggest a change" onPress={() => write("change", picked()!)} />
              <Button
                testID="comment-ask"
                action="ask-about-words"
                variant="ghost"
                size={size()}
                label="Ask Teumi"
                onPress={() => {
                  const words = readable(picked()!.quote);
                  close();
                  props.hand({ about: words });
                }}
              />
            </If>
            <If when={!picked()}>
              <Button testID="comment-whole" action="comment-whole" size={size()} label="Comment on all of it" onPress={() => write("comment", WHOLE)} />
              <Button testID="comment-look" action="look-it-over" size={size()} label="Have Teumi look it over" onPress={() => (close(), props.hand(LOOK_OVER))} />
            </If>
            <View class="flex-1" />
            <Button testID="comment-not" action="close-comment" variant="ghost" size={size()} label="Close" onPress={close} />
          </View>
        </If>
      </View>
    </If>
  );
  // Gone from under its words, or settled by somebody else: what was open of it is over.
  effect(() => void (shown() && !one() && shown.set("")));
  return { words, list, bar, busy, begin, close };
}

type Parts = {
  idea: string;
  text: () => string;
  onChanged: () => Promise<unknown>;
  onPage: (idea: Idea) => void;
  hand: (hand: Hand) => void;
  onDelete: (c: Comment) => void;
};

/** What was settled, out of sight until somebody looks. */
function Settled(props: Parts & { threads: Thread[] }) {
  const all = signal(false);
  return (
    <View class="gap-4">
      <Button testID="comments-settled" action="settled-comments" variant="ghost" size={size()} class="self-start -ml-3 max-wide:-ml-4" label={all() ? "Hide the settled ones" : `Settled (${props.threads.length})`} onPress={() => all.set(!all())} />
      <If when={all()}>
        <Each of={[...props.threads].reverse()} key={(t) => t.first.id}>
          {(t) => <One idea={props.idea} text={props.text} onChanged={props.onChanged} onPage={props.onPage} hand={props.hand} onDelete={props.onDelete} thread={t()} />}
        </Each>
      </If>
    </View>
  );
}

const STATE: Record<Comment["state"], string> = { open: "", done: "Done", accepted: "Accepted", declined: "Declined" };

/** A comment or a suggested change, with what was answered. */
function One(props: Parts & { thread: Thread; /** At the foot of the page, while it stands in the list too. */ bar?: boolean }) {
  const here = untracked(() => (props.bar ? "bar-" : ""));
  const first = () => props.thread.first;
  const id = untracked(() => props.thread.first.id);
  const answering = () => !!answers()[id];
  const wide = signal(false);
  const act = acting(props);
  const settled = () => first().settled;
  return (
    <View testID={`${here}comment-${first().id}`} class="gap-2 border-l-4 border-border pl-3">
      <If when={!suggests(first())}>
        <Meta class="italic">{first().quote ? `“${short(readable(first().quote))}”` : "On the whole page"}</Meta>
        <If when={first().state === "open" && !stands(props.text(), first())}>
          <Meta testID={`${here}comment-moved-${first().id}`}>The page says this in other words now.</Meta>
        </If>
      </If>
      <Said {...act} here={here} c={first()} text={props.text} hand={props.hand} />
      <Each of={props.thread.answers} key={(c) => c.id}>
        {(c) => (
          <View class="border-l border-border pl-3">
            <Said {...act} here={here} c={c()} text={props.text} hand={props.hand} />
          </View>
        )}
      </Each>
      <If when={!!settled()}>
        <Meta>{`${STATE[first().state]}, by ${whoOf(settled()!.by)}, ${ago(settled()!.at_ms)}`}</Meta>
      </If>
      <If when={!!act.note()}>
        <Meta testID={`${here}comment-note-${first().id}`}>{act.note()}</Meta>
      </If>
      <If when={mayWrite()}>
        <If when={answering()}>
          <Answer here={here} idea={props.idea} to={first().id} onSaid={() => void props.onChanged()} />
        </If>
        <If when={!answering()}>
          <View class="-ml-3 flex-row flex-wrap items-center gap-x-1 max-wide:-ml-4 max-wide:gap-x-0">
            <Button testID={`${here}comment-answer-${first().id}`} action="answer-comment" about={about(first())} variant="ghost" size={size()} label="Answer" onPress={() => keepAnswer(id, { idea: props.idea, words: "" })} />
            <If when={!suggests(first()) && first().state !== "accepted"}>
              <Button
                testID={`${here}comment-done-${first().id}`}
                action="settle-comment"
                about={about(first())}
                variant="ghost"
                size={size()}
                label={first().state === "open" ? "Done" : "Open again"}
                disabled={act.busy()}
                onPress={() => void act.settle(first(), first().state === "open" ? "done" : "open")}
              />
            </If>
            <If when={!focused() || wide()}>
              <Button testID={`${here}comment-delete-${first().id}`} action="delete-comment" about={about(first())} variant="ghost" size={size()} label="Delete" onPress={() => props.onDelete(first())} />
            </If>
            <If when={focused() && !wide()}>
              <Button testID={`${here}comment-more-${first().id}`} action="more-of-comment" about={about(first())} variant="ghost" size={size()} label="More" onPress={() => wide.set(true)} />
            </If>
          </View>
        </If>
      </If>
    </View>
  );
}

/** The presses on a comment and its answers, one at a time. */
function acting(props: Parts) {
  const busy = signal(false);
  const note = signal("");
  /** The hub looks closer than the marks here do: the page that it found a change doesn't fit on, by change. */
  const unfit = signal<Record<string, string>>({});
  const go = async (what: () => Promise<unknown>) => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    try {
      await what();
    } catch (error) {
      note.set(commentFailure(error));
    }
    await props.onChanged().catch(() => {});
    busy.set(false);
  };
  return {
    busy,
    note,
    unfit,
    settle: (c: Comment, state: "open" | "done" | "declined") => go(() => settleComment(props.idea, c.id, state)),
    accept: (c: Comment) =>
      go(async () => {
        const text = untracked(props.text);
        const { idea } = await acceptChange(props.idea, c.id).catch((error) => {
          if (error instanceof ApiError && error.code === "words_changed") unfit.set({ ...untracked(unfit), [c.id]: text });
          throw error;
        });
        props.onPage(idea);
        toast("It's on the page");
      }),
  };
}

/** What one person, or Teumi for one, said: the change it suggests, its words, and who and when. */
function Said(props: ReturnType<typeof acting> & { here: string; c: Comment; text: () => string; hand: (hand: Hand) => void }) {
  const waits = () => suggests(props.c) && props.c.state === "open";
  const fits = () => stands(props.text(), props.c) && props.unfit()[props.c.id] !== props.text();
  const diff = () => wordDiff(unmarked(props.c.quote), unmarked(props.c.change ?? ""));
  return (
    <View testID={`${props.here}said-${props.c.id}`} class="gap-1">
      <If when={suggests(props.c)}>
        <View testID={`${props.here}change-${props.c.id}`} class="gap-2">
          <Each of={diff()}>{(s) => <Changed stretch={s()} class="leading-[1.55]" />}</Each>
          <If when={diff().length === 0}>
            <Note>{`“${short(readable(props.c.quote))}” would say the same and look different.`}</Note>
          </If>
        </View>
      </If>
      <If when={!!props.c.words}>
        <Text class="text-body leading-[1.5] text-foreground max-wide:text-input">{props.c.words}</Text>
      </If>
      <Meta>{`${suggests(props.c) ? "Suggested by " : ""}${whoOf(props.c.by)}, ${ago(props.c.created_at_ms)}${suggests(props.c) && props.c.on && props.c.settled ? ` · ${STATE[props.c.state]} by ${whoOf(props.c.settled.by)}` : ""}${props.c.asked ? ` · With Teumi since ${ago(props.c.asked.at_ms)}` : ""}`}</Meta>
      <If when={waits() && mayWrite()}>
        <If when={!fits()}>
          <Meta testID={`${props.here}change-moved-${props.c.id}`}>Somebody changed these words on the page since.</Meta>
        </If>
        <View class="flex-row flex-wrap items-center gap-2 pt-1">
          <If when={fits()}>
            <Button testID={`${props.here}change-accept-${props.c.id}`} action="accept-change" about={about(props.c)} variant="primary" size={size()} label="Accept" disabled={props.busy()} onPress={() => void props.accept(props.c)} />
          </If>
          <If when={!fits()}>
            <Button
              testID={`${props.here}change-refit-${props.c.id}`}
              action="refit-change"
              about={about(props.c)}
              size={size()}
              label="Ask Teumi to fit it in"
              onPress={() => props.hand({ say: "The page changed since this was suggested. Suggest it again for what the page says now.", comments: [props.c.on ?? props.c.id] })}
            />
          </If>
          <Button testID={`${props.here}change-decline-${props.c.id}`} action="decline-change" about={about(props.c)} variant="ghost" size={size()} label="Decline" disabled={props.busy()} onPress={() => void props.settle(props.c, "declined")} />
        </View>
      </If>
      <If when={suggests(props.c) && props.c.state === "declined" && mayWrite()}>
        <Button testID={`${props.here}change-reopen-${props.c.id}`} action="reopen-change" about={about(props.c)} variant="ghost" size={size()} class="self-start -ml-3 max-wide:-ml-4" label="Open again" disabled={props.busy()} onPress={() => void props.settle(props.c, "open")} />
      </If>
    </View>
  );
}

/** What was written on while `said` was on its way. */
const rest = (now: string, said: string) => (now.trim() === said ? "" : now.trimStart().startsWith(said) ? now.trimStart().slice(said.length).trimStart() : now);

/** Adds something once, however often it is tried with the same words. */
function adding(idea: string, onSaid: () => void) {
  const busy = signal(false);
  const note = signal("");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  let last = { said: "", key: "" };
  const add = async (said: Parameters<typeof addComment>[1], sent: () => void) => {
    if (busy()) return;
    if ((said.words ?? "").length > WORDS_MAX) return note.set("That's too long for a comment.");
    const same = JSON.stringify(said);
    if (last.said !== same) last = { said: same, key: newKey() };
    busy.set(true);
    note.set("");
    try {
      await addComment(idea, said, last.key);
      sent();
      if (alive) onSaid();
    } catch (error) {
      if (alive) note.set(commentFailure(error));
    }
    busy.set(false);
  };
  return { busy, note, add };
}

function Answer(props: { here: string; idea: string; to: string; onSaid: () => void }) {
  const { to, idea } = untracked(() => ({ to: props.to, idea: props.idea }));
  const words = () => answers()[to]?.words ?? "";
  const { busy, note, add } = adding(untracked(() => props.idea), () => props.onSaid());
  const go = () => {
    const said = words().trim();
    if (said && !busy()) void add({ on: to, words: said }, () => keepAnswer(to, rest(words(), said) ? { idea, words: rest(words(), said) } : undefined));
  };
  const box = sendWith(go);
  return (
    <View class="gap-2" {...box}>
      <Input
        testID={`${props.here}answer-text-${props.to}`}
        multiline
        autoFocus
        value={words()}
        onChange={(e: { value: string }) => keepAnswer(to, { idea, words: e.value })}
        placeholder="Your answer"
        accessibilityLabel="Your answer"
        class={`${BOX} max-h-40 min-h-11`}
      />
      <View class="flex-row flex-wrap items-center gap-2">
        <Button testID={`${props.here}answer-send-${props.to}`} action="send-answer" variant="primary" size={size()} label="Answer" disabled={busy() || !words().trim()} onPress={go} />
        <Button testID={`${props.here}answer-not-${props.to}`} action="stop-answer" variant="ghost" size={size()} label="Cancel" onPress={() => keepAnswer(to)} />
        <If when={!!note()}>
          <Meta testID={`${props.here}answer-note-${props.to}`} class="flex-1">{note()}</Meta>
        </If>
      </View>
    </View>
  );
}

/** The box for a comment, or for other words in place of some. */
function Write(props: { idea: string; writing: Writing; onClose: () => void; onSaid: () => void; onDraft: (on: Spot, why: string) => void }) {
  const { kind, on } = untracked(() => props.writing);
  const kept = (what: string) => `${what} ${untracked(() => props.idea)} ${on.quote}`;
  const words = signal(typed.get(kept("comment")) ?? "");
  const change = signal(typed.get(kept("change")) ?? on.quote);
  effect(() => keep(kept("comment"), words()));
  effect(() => keep(kept("change"), change() === on.quote ? "" : change()));
  const { busy, note, add } = adding(untracked(() => props.idea), () => props.onSaid());
  let going = "";
  const sent = () => {
    keep(kept("comment"), rest(words(), going));
    keep(kept("change"), "");
  };
  const ready = () => (kind === "change" ? change() !== on.quote : !!words().trim());
  const go = () => void (ready() && !busy() && add({ ...on, words: (going = words().trim()), ...(kind === "change" ? { change: change() } : {}) }, sent));
  const box = sendWith(go);
  const close = () => {
    words.set("");
    change.set(on.quote);
    props.onClose();
  };
  return (
    <View testID="comment-write" class="gap-2" {...box}>
      <Meta>{on.quote ? (kind === "change" ? "Change these words. The page stays as it is until somebody accepts." : `“${short(readable(on.quote))}”`) : "On the whole page"}</Meta>
      <If when={kind === "change"}>
        <Input
          testID="change-text"
          multiline
          autoFocus
          value={change()}
          onChange={(e: { value: string }) => change.set(e.value)}
          accessibilityLabel="The words as they would be"
          class={`${BOX} max-h-60 min-h-20`}
        />
      </If>
      <Input
        testID="comment-text"
        multiline
        autoFocus={kind === "comment"}
        value={words()}
        onChange={(e: { value: string }) => words.set(e.value)}
        placeholder={kind === "change" ? "Why? You can leave this out." : "What do you think?"}
        accessibilityLabel={kind === "change" ? "Why" : "Your comment"}
        class={`${BOX} max-h-40 min-h-11`}
      />
      <View class="flex-row flex-wrap items-center gap-2">
        <Button testID="comment-send" action="send-comment" variant="primary" size={size()} label={kind === "change" ? "Suggest it" : "Add comment"} disabled={busy() || !ready()} onPress={go} />
        <If when={kind === "change"}>
          <Button testID="change-draft" action="draft-change" size={size()} label="Draft it for me" onPress={() => props.onDraft(on, words().trim())} />
        </If>
        <Button testID="comment-cancel" action="stop-comment" variant="ghost" size={size()} label="Cancel" onPress={close} />
      </View>
      <If when={!!note()}>
        <Meta testID="comment-note">{note()}</Meta>
      </If>
    </View>
  );
}

/** Reads an idea's comments, and says so only when something changed: a selection on the page stays. */
export function commentsOf(idea: string) {
  const comments = signal<Comment[]>([]);
  const known = signal(false);
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const read = async () => {
    const now = await listComments(idea);
    if (!alive) return;
    known.set(true);
    if (JSON.stringify(now) !== JSON.stringify(untracked(comments))) comments.set(now);
  };
  return { comments, known, read };
}
