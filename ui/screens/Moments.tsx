// Hearing what was said (IDEA-020): the button beside a thought, and a talk whose sentences can be
// pressed, to hear one in the recording or to keep it as a thought.

import { cleanup, computed, effect, signal, untracked, View } from "nsh";
import { TextView, type TextViewDocument } from "nsh/base";
import { Button, isWide, Meta } from "../components";
import { ApiError } from "../hub";
import { clock } from "../ideaFiles";
import { markThought, type Talk, type Thought } from "../ideas";
import { canHear, findRecordings, hear, hearing, hearOn, pauseHearing, recordingOf, type Sentence, sentencesOf, stopHearing, thoughtIn } from "../moments";
import { recording } from "../recorder";

const size = () => (isWide() ? "sm" : "md");

export function HearThought(props: { idea: string; thought: Thought }) {
  const key = () => `thought ${props.thought.id}`;
  const on = () => (hearing()?.key === key() ? hearing() : null);
  const can = () => canHear(props.idea, props.thought.talk_id, props.thought.said);
  // Without this button nothing would stop it.
  const mine = untracked(key);
  const end = () => untracked(hearing)?.key === mine && stopHearing();
  effect(() => void (!can() && end()));
  cleanup(() => void end());
  const press = () => {
    if (on() && on()!.state !== "paused") return pauseHearing();
    const { talk_id: talk, said } = props.thought;
    void hear({ key: key(), idea: props.idea, talk, said });
  };
  return (
    <If when={can()}>
      <Button testID={`thought-hear-${props.thought.id}`} action="hear-thought" about={`“${props.thought.words}”`} variant="ghost" size={size()} label={on() && on()!.state !== "paused" ? "Pause" : "Hear it"} onPress={press} />
    </If>
  );
}

/** Why a thought could not be heard. */
export function HearNote(props: { thought: Thought }) {
  return (
    <If when={hearing()?.key === `thought ${props.thought.id}` && !!hearing()?.note}>
      <Meta testID={`thought-hear-note-${props.thought.id}`}>{hearing()!.note}</Meta>
    </If>
  );
}

type Chosen = { from: number; to: number };

/** What was said, line by line and as it is: a talk is nobody's Markdown. */
const plain = (text: string): TextViewDocument => ({
  blocks: text
    .split(/\r?\n/)
    .filter((line) => line.trim())
    .map((line) => ({ type: "paragraph", content: [{ type: "text", text: line }] })),
});

/** Most sentences in a paragraph: a talk pasted as one line is drawn anew in parts, not as a whole. */
const PARAGRAPH = 40;
/** The most a thought holds, in bytes (the hub refuses more). */
const THOUGHT_MAX = 4 * 1024;

/** The talk as paragraphs, every sentence of it a link that chooses it. */
function documentOf(all: Sentence[], thoughts: readonly Thought[], chosen: Chosen | null): TextViewDocument {
  type Block = Extract<TextViewDocument["blocks"][number], { type: "paragraph" }>;
  const blocks: Block[] = [];
  // Both are in order, so one walk finds which sentences are thoughts.
  const taken = [...thoughts].sort((a, b) => a.start - b.start);
  let next = 0;
  let here = 0;
  for (const one of all) {
    if (blocks.length === 0 || one.gap.includes("\n") || ++here >= PARAGRAPH) {
      blocks.push({ type: "paragraph", content: [] });
      here = 0;
    }
    else if (one.gap) blocks[blocks.length - 1].content.push({ type: "text", text: " " });
    while (next < taken.length && taken[next].end <= one.start) next++;
    const words = { type: "text" as const, text: one.words };
    const kept = next < taken.length && taken[next].start < one.end ? { type: "underline" as const, content: [words] } : words;
    const picked = chosen && one.n >= chosen.from && one.n <= chosen.to;
    blocks[blocks.length - 1].content.push({ type: "link", url: `#sentence-${one.n}`, title: "Press to choose this sentence", content: [picked ? { type: "highlight", content: [kept] } : kept] });
  }
  return { blocks };
}

function keepFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "No connection. Try again once it's back.";
  if (error.code === "thought_there") return "Some of this is a thought already.";
  if (error.status === 404) return "This talk is gone. Someone deleted it.";
  if (error.status === 403) return "You can look at this idea, but not change it.";
  return "That didn't work. Try again.";
}

/** What a talk's page shows of its sentences. `bar` stays in sight under the words. */
export function talkWords(props: { idea: string; talk: () => Talk | null; thoughts: () => Thought[]; onKept: (thought: Thought) => void }) {
  const all = computed(() => (props.talk() ? sentencesOf(props.talk()!) : []));
  const chosen = signal<Chosen | null>(null);
  const note = signal("");
  const busy = signal(false);
  let alive = true;
  void findRecordings(props.idea).catch(() => {});
  cleanup(() => {
    alive = false;
    stopHearing();
  });
  const talkId = () => props.talk()?.id ?? "";
  const heard = () => all().some((s) => canHear(props.idea, talkId(), s.said));
  effect(() => void (recording() && untracked(hearing) && stopHearing()));
  const press = (n: number) => {
    const one = untracked(all)[n - 1];
    if (!one) return;
    chosen.set({ from: n, to: n });
    note.set("");
    if (untracked(() => canHear(props.idea, talkId(), one.said))) void hear({ key: "talk", idea: props.idea, talk: untracked(talkId), said: one.said, toEnd: true });
  };
  const close = () => {
    chosen.set(null);
    stopHearing();
  };
  const ends = () => ({ from: all()[chosen()!.from - 1], to: all()[chosen()!.to - 1] });
  const thought = () => thoughtIn(props.thoughts(), ends().from, ends().to);
  const more = () => {
    const now = chosen()!;
    return now.to < all().length && all()[now.to].end - ends().from.start <= THOUGHT_MAX && !thoughtIn(props.thoughts(), all()[now.to], all()[now.to]);
  };
  const keep = async () => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    const what = chosen()!;
    let text = "Kept. It's under Thoughts, on the idea's page.";
    try {
      props.onKept(await markThought(props.idea, talkId(), what.from, what.to));
    } catch (error) {
      text = keepFailure(error);
    }
    // Another sentence may be chosen by now.
    if (alive && untracked(chosen) === what) note.set(text);
    busy.set(false);
  };
  const words = () => (
    <View testID="talk-words" class="gap-3">
      <If when={all().length > 0}>
        <Meta testID="talk-hint">{heard() ? "Press a sentence to hear it, or to keep it as a thought." : "Press a sentence to keep it as a thought."}</Meta>
      </If>
      <TextView
        document={all().length > 0 ? documentOf(all(), props.thoughts(), chosen()) : plain(props.talk()?.body ?? "")}
        selectable
        contextMenu={[{ id: "copy" }]}
        onLinkPress={(e: { url: string }) => press(Number(e.url.replace("#sentence-", "")))}
        class="gap-3 text-input leading-[1.55] text-foreground"
        classes={{
          paragraph: "text-input leading-[1.55] text-foreground",
          link: "text-foreground no-underline",
          underline: "underline decoration-attention",
          highlight: "bg-attention-bg text-foreground",
        }}
      />
    </View>
  );
  const playing = () => hearing()?.key === "talk" && hearing()!.state !== "paused";
  const sound = () => canHear(props.idea, talkId(), ends().from.said);
  const play = () => {
    if (playing()) return pauseHearing();
    if (hearing()?.key === "talk" && !hearing()!.note && !hearing()!.over) return void hearOn();
    press(chosen()!.from);
  };
  const says = () => {
    if (hearing()?.note) return hearing()!.note;
    if (note()) return note();
    if (thought()) return "This is a thought already.";
    if (sound() && recordingOf(props.idea, talkId())?.mime_type === "audio/mpeg") return "With an MP3 it may start some seconds off.";
    return "";
  };
  const bar = () => (
    <If when={!!chosen()}>
      <View testID="talk-bar" class="gap-2 border-t border-border bg-card px-4 py-3">
        <View class="flex-row flex-wrap items-center gap-2">
          <If when={sound()}>
            <Button testID="talk-play" action="hear-sentence" size={size()} label={playing() ? "Pause" : "Play"} accessibilityLabel={playing() ? "Pause the recording" : "Play the recording"} onPress={play} />
            <Meta testID="talk-clock" class="min-w-20 tabular-nums">{hearing()?.length ? `${clock(hearing()!.at)} / ${clock(hearing()!.length)}` : clock(hearing()?.at ?? 0)}</Meta>
          </If>
          <If when={!thought()}>
            <Button testID="talk-keep" action="keep-thought" variant="primary" size={size()} label="Keep as a thought" disabled={busy()} onPress={() => void keep()} />
            <If when={more()}>
              <Button testID="talk-more" action="longer-thought" variant="ghost" size={size()} label="Add the next sentence" onPress={() => chosen.set({ ...chosen()!, to: chosen()!.to + 1 })} />
            </If>
          </If>
          <View class="flex-1" />
          <Button testID="talk-close" action="close-sentence" variant="ghost" size={size()} label="Close" onPress={close} />
        </View>
        <If when={!!says()}>
          <Meta testID="talk-says">{says()}</Meta>
        </If>
      </View>
    </If>
  );
  return { words, bar };
}
