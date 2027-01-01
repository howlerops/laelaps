// The transcript (standard §6 Transcript): one conversation, in the reading typeface. Your message
// stands on a soft band with the gold bar; the agent's words are plain text; the steps between them
// fold into one line that opens; the step going on now is spelled out at the end; the files a turn
// changed come after its answer. While a run goes on its plan is a checklist above the step it is at;
// after it, one line that opens. Commands, files and output are Geist Mono. A question is asked where
// a message is typed (the screen's), not here. On a task's own page (`work`) the steps and the files are the
// panel's (Work.tsx): here a finished step is one line that opens there, and the files another.

import type { JSX } from "nsh";
import { computed, signal, Text, View } from "nsh";
import { Button as BaseButton, TextView } from "nsh/base";
import {
  askedFor,
  type Block,
  blocks,
  byLine,
  type Changed,
  commandOf,
  countLines,
  currentPlan,
  currentStep,
  type Diff,
  diffLines,
  failureOf,
  footerOf,
  type Item,
  lineOf,
  lostWords,
  outcomeOf,
  isGoing,
  planLine,
  type PlanPoint,
  planWindow,
  severalWrote,
  stepsLine,
  stepWords,
} from "../transcript";
import { withoutSuggestions } from "../context";
import { Button, Icon } from "./Button";
import { StatusDot } from "./Status";
import { ChangedLine, StepDone } from "./Work";
import type { StepAt, WorkView } from "../workview";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

/** The most lines a diff or an output shows before "N more lines". */
const MAX_DIFF = 40;
const MAX_OUTPUT = 8;

const MONO = "font-mono text-row leading-[1.5]";
const PROSE = "text-body leading-[1.5] text-foreground max-wide:text-input";
const FOCUS = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring";

/** The left column of a line: a mark in a fixed-width gutter, so the text after it aligns. */
function Mark(props: { glyph: string; tone?: string }) {
  return <Text class={join(MONO, "w-5 shrink-0", props.tone ?? "text-muted-foreground")}>{props.glyph}</Text>;
}

/** A step's mark: ✓ green once done, ✗ red when it failed, • while it goes on. */
const stepGlyph = (status: string | undefined) => (status === "failed" || status === "error" ? "✗" : status === "completed" || status === "finished" ? "✓" : "•");
const stepTone = (status: string | undefined) =>
  status === "failed" || status === "error" ? "text-destructive" : status === "completed" || status === "finished" ? "text-done" : "text-muted-foreground";

/** A message a person may keep as an entry of the project's context. */
function KeepButton(props: { item: Item; onKeep: (item: Item) => void }) {
  return <Button testID={`keep-${props.item.key}`} size="sm" variant="ghost" class="-ml-3 self-start" label="Keep" accessibilityLabel="Keep this for later tasks" onPress={() => props.onKeep(props.item)} />;
}

function UserLine(props: { item: Item; by: string }) {
  return (
    <View
      testID={`msg-${props.item.key}`}
      accessibilityLabel={lineOf(props.item, props.by) ?? undefined}
      class="gap-1.5 border-l-4 border-attention bg-raised py-3 pl-3 pr-4 max-wide:-mx-4"
    >
      <If when={props.by}>
        <Text testID={`by-${props.item.key}`} class="text-meta font-medium text-muted-foreground">{props.by}</Text>
      </If>
      <If when={props.item.text}>
        <Text class={join(PROSE, "font-medium")}>{props.item.text}</Text>
      </If>
      <If when={(props.item.files ?? []).length > 0}>
        <View class="flex-row flex-wrap gap-1.5">
          <Each of={props.item.files ?? []}>
            {(name) => (
              // No wider than the message: a long name takes a second line there, and is cut after that.
              <View testID={`file-of-${props.item.key}`} class="min-h-6 max-w-full flex-row items-center rounded-sm bg-accent px-2 py-0.5">
                <Text class="shrink font-mono text-meta text-muted-foreground line-clamp-2">{name()}</Text>
              </View>
            )}
          </Each>
        </View>
      </If>
    </View>
  );
}

function AgentText(props: { item: Item }) {
  return (
    <View testID={`msg-${props.item.key}`} accessibilityLabel={lineOf(props.item) ?? undefined}>
      <TextView
        markdown={withoutSuggestions(props.item.text ?? "")}
        // What stands on a line of its own stays there, as the agent's own terminal shows it.
        options={{ preserveLineBreaks: true }}
        class={join(PROSE, "gap-3")}
        classes={{
          paragraph: PROSE,
          heading: join(PROSE, "font-semibold"),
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

/** A diff (standard §6): the path, then the changed lines on `diff-add` / `diff-del`. */
export function DiffBlock(props: { diff: Diff; max?: number }) {
  const lines = () => diffLines(props.diff.oldText, props.diff.newText);
  const count = () => countLines(props.diff);
  const max = () => props.max ?? MAX_DIFF;
  const shown = () => lines().slice(0, max());
  return (
    <View testID={`diff-${props.diff.path}`} class="overflow-hidden rounded-md bg-card">
      <View class="flex-row items-center gap-2 px-3 py-1.5">
        <Text class="flex-1 font-mono text-meta text-muted-foreground truncate">{props.diff.path}</Text>
        <Text class="font-mono text-meta text-done">{`+${count().added}`}</Text>
        <Text class="font-mono text-meta text-destructive">{`−${count().removed}`}</Text>
      </View>
      <Each of={shown()}>
        {(line) => (
          <View
            class={join(
              "flex-row px-2",
              line().op === "+" ? "bg-diff-add" : line().op === "-" ? "bg-diff-del" : undefined,
            )}
          >
            <Text class={join(MONO, "w-4 shrink-0", line().op === "+" ? "text-done" : line().op === "-" ? "text-destructive" : "text-muted-foreground")}>
              {line().op === " " ? "" : line().op}
            </Text>
            <Text class={join(MONO, "flex-1", line().op === " " ? "text-muted-foreground" : "text-foreground")}>{line().text || " "}</Text>
          </View>
        )}
      </Each>
      <If when={lines().length > max()}>
        <Text class="px-3 py-1 font-mono text-meta text-muted-foreground">{`${lines().length - max()} more lines`}</Text>
      </If>
    </View>
  );
}

/** The last lines of a text, with "… N more lines" above them when cut. */
export function Tail(props: { text: string; max?: number }) {
  const all = () => props.text.replace(/\n+$/, "").split("\n");
  const max = () => props.max ?? MAX_OUTPUT;
  return (
    <View>
      <If when={all().length > max()}>
        <Text class={join(MONO, "text-muted-foreground")}>{`… ${all().length - max()} more lines`}</Text>
      </If>
      <Text class={join(MONO, "text-muted-foreground")}>{all().slice(-max()).join("\n")}</Text>
    </View>
  );
}

/** One step of an opened fold: what it did, then its diff or the end of its output. */
function StepRow(props: { item: Item }) {
  const words = () => stepWords(props.item);
  const title = () => (props.item.kind === "subagent" ? { verb: "Helper", what: props.item.name ?? props.item.key } : words());
  if (props.item.kind === "reasoning") {
    return (
      <View class="flex-row">
        <Mark glyph="•" />
        <Text class="flex-1 text-row leading-[1.5] text-muted-foreground">{props.item.text || "Thinking…"}</Text>
      </View>
    );
  }
  return (
    <View testID={`tool-${props.item.key}`} accessibilityLabel={lineOf(props.item) ?? undefined} class="gap-1.5">
      <View class="flex-row">
        <Mark glyph={stepGlyph(props.item.status)} tone={stepTone(props.item.status)} />
        <Text class="flex-1 text-row leading-[1.5] text-foreground">
          {title().verb ? `${title().verb} ` : ""}
          <Text class={title().verb ? "font-mono" : undefined}>{title().what}</Text>
        </Text>
      </View>
      <View class="gap-1.5 pl-5">
        <If when={!!commandOf(props.item) && !words().verb}>
          <Text class={join(MONO, "text-muted-foreground")}>{`$ ${commandOf(props.item)}`}</Text>
        </If>
        <Each of={props.item.diffs ?? []} key={(d) => d.path}>
          {(diff) => <DiffBlock diff={diff()} />}
        </Each>
        <If when={props.item.output}>
          <Tail text={props.item.output!} />
        </If>
        <If when={props.item.result && !props.item.output && (props.item.diffs ?? []).length === 0}>
          <Tail text={props.item.result!} max={3} />
        </If>
      </View>
    </View>
  );
}

/** A line that opens and closes what is under it. */
function Fold(props: { testID: string; label: string; open: boolean; onPress: () => void; line: JSX.Element; children?: JSX.Element }) {
  return (
    <View class="gap-3">
      <BaseButton
        testID={props.testID}
        accessibilityLabel={`${props.label}. ${props.open ? "Close" : "Open"}`}
        onPress={props.onPress}
        hitSlop={6}
        class={join("min-h-7 flex-row items-center rounded-sm max-wide:min-h-9", FOCUS)}
      >
        {props.line}
        <Icon name={props.open ? "chevron-down" : "chevron"} tone="muted-foreground" />
      </BaseButton>
      <If when={props.open}>
        <View class="gap-3 pb-1">{props.children}</View>
      </If>
    </View>
  );
}

function Steps(props: { id: string; items: Item[]; live: boolean; open: boolean; onPress: () => void }) {
  const failed = () => props.items.filter((item) => item.kind === "tool").at(-1)?.status === "failed";
  /** Not over yet: more may come, or its last step waits for an answer. */
  const live = () => props.live || props.items.some(isGoing);
  const glyph = () => (live() ? "•" : failed() ? "✗" : "✓");
  return (
    <Fold
      testID={props.id}
      label={stepsLine(props.items)}
      open={props.open}
      onPress={props.onPress}
      line={
        <>
          <Mark glyph={glyph()} tone={live() ? undefined : failed() ? "text-destructive" : "text-done"} />
          <Text class="flex-1 text-body leading-[1.5] text-muted-foreground">{stepsLine(props.items)}</Text>
        </>
      }
    >
      <Each of={props.items} key={(item) => item.id}>
        {(item) => <StepRow item={item()} />}
      </Each>
    </Fold>
  );
}

const pointMark = { completed: "✓", in_progress: "•", pending: "○" } as const;
const pointWords = { completed: "done", in_progress: "now", pending: "to do" } as const;

/** The points of a plan, each with its mark. A long one shows the part it is at. */
function PlanPoints(props: { points: PlanPoint[]; live: boolean }) {
  const part = () => (props.live ? planWindow(props.points) : { before: 0, shown: props.points, after: 0 });
  const more = (text: string) => <Text class="pl-5 text-meta text-muted-foreground">{text}</Text>;
  return (
    <View class="gap-1">
      <If when={part().before > 0}>{more(`${part().before} more before`)}</If>
      <Each of={part().shown}>
        {(point) => (
          <View class="flex-row" accessibilityLabel={`${point().text}: ${pointWords[point().status]}`}>
            <Mark glyph={pointMark[point().status]} tone={point().status === "completed" ? "text-done" : point().status === "in_progress" ? "text-attention" : undefined} />
            <Text class={join("flex-1 text-row leading-[1.5]", point().status === "in_progress" ? "font-medium text-foreground" : "text-muted-foreground")}>{point().text}</Text>
          </View>
        )}
      </Each>
      <If when={part().after > 0}>{more(`${part().after} more after`)}</If>
    </View>
  );
}

/** The files a turn changed: one line each, opening to its diff. */
function ChangedFiles(props: { files: Changed[]; isOpen: (id: string) => boolean; onPress: (id: string) => void; id: string }) {
  return (
    <View class="gap-1">
      <Each of={props.files} key={(f) => f.path}>
        {(file) => {
          const id = () => `${props.id}:${file().path}`;
          return (
            <Fold
              testID={`changed-${file().path}`}
              label={`Changed ${file().path}: ${file().added} added, ${file().removed} removed`}
              open={props.isOpen(id())}
              onPress={() => props.onPress(id())}
              line={
                <View class="flex-1 flex-row items-center gap-2">
                  <Text class="text-body text-muted-foreground">Changed</Text>
                  <Text class="shrink font-mono text-row text-foreground truncate">{file().path}</Text>
                  <Text class="font-mono text-row text-done">{`+${file().added}`}</Text>
                  <Text class="font-mono text-row text-destructive">{`−${file().removed}`}</Text>
                </View>
              }
            >
              <Each of={file().diffs}>{(diff) => <DiffBlock diff={diff()} />}</Each>
            </Fold>
          );
        }}
      </Each>
    </View>
  );
}

/** A question that was answered: what was said, and to what. */
function Answered(props: { item: Item; by: string }) {
  return (
    <View testID={`answered-${props.item.key}`} class="flex-row">
      <Mark glyph="❯" tone="text-attention" />
      <Text class="flex-1 text-body leading-[1.5] text-muted-foreground">
        {props.by ? `${outcomeOf(props.item)} (${props.by}): ` : `${outcomeOf(props.item)}: `}
        <Text class={askedFor(props.item) ? undefined : "font-mono text-row"}>{askedFor(props.item) ?? props.item.title ?? "a question"}</Text>
      </Text>
    </View>
  );
}

/** A run's end: how long it took, or what went wrong in plain words with the agent's own under it. */
function RunEnd(props: { item: Item; agent: string }) {
  if (props.item.status !== "error") return <Text class="text-meta text-muted-foreground">{footerOf(props.item)}</Text>;
  const failure = () => failureOf(props.item, props.agent);
  return (
    <View testID="run-failed" class="gap-1">
      <View class="flex-row">
        <Mark glyph="✗" tone="text-destructive" />
        <Text class={join(PROSE, "flex-1 font-semibold")}>{failure().title}</Text>
      </View>
      <Text class={join(PROSE, "pl-5")}>{failure().meaning}</Text>
      <If when={props.item.message && !failure().told}>
        <Text class={join(MONO, "pl-5 pt-1 text-muted-foreground")}>{props.item.message?.replace(/^harness_missing: /, "")}</Text>
      </If>
    </View>
  );
}

/** The conversation, in order. `agent` is the agent's name ("Claude Code"), for what went wrong. */
export function Transcript(props: { items: Item[]; running: boolean; agent: string; /** The person reading: the others are named beside what they wrote. */ me?: string; /** Its files are kept by backups (a cloud copy with a repo). */ backups?: boolean; testID?: string; /** Offers Keep on what a person wrote and on each turn's last answer. */ onKeep?: (item: Item) => void; /** The task's steps and files: a step is then one line that opens there, and so is what an answer changed. */ work?: WorkView }) {
  /** The folds that are open, by block id. */
  const open = signal<Record<string, boolean>>({});
  const isOpen = (id: string) => open()[id] === true;
  const toggle = (id: string) => open.set({ ...open(), [id]: !open()[id] });
  const several = computed(() => props.me !== undefined && severalWrote(props.items, props.me));
  const by = (item: Item) => byLine(item, props.me, several());
  const drawn = computed<Block[]>(() => {
    const all = blocks(props.items, props.running);
    if (!props.work) return all;
    // The steps are the plan, and what a run has changed so far is in them.
    const last = all.at(-1);
    return all.filter((b) => b.kind !== "plan" && !(props.running && b === last && b.kind === "changed"));
  });
  /** The messages that offer Keep: the person's own, and the last text of each finished turn. */
  const keepable = computed<Set<string>>(() => {
    const out = new Set<string>();
    if (!props.onKeep) return out;
    let over = !props.running;
    for (const b of [...drawn()].reverse()) {
      if (b.kind !== "item") continue;
      if (b.item.kind === "user") {
        if (b.item.text) out.add(b.id);
        over = true;
      } else if (b.item.kind === "text" && over) {
        out.add(b.id);
        over = false;
      }
    }
    return out;
  });
  const keep = (id: string, item: () => Item) => (
    <If when={keepable().has(id)}>
      <KeepButton item={item()} onKeep={(i) => props.onKeep?.(i)} />
    </If>
  );
  const now = () => (props.running ? currentStep(props.items) : null);
  const plan = () => (props.running && !props.work ? currentPlan(props.items) : null);
  /** Steps still to come may join the last fold, so it has no ✓ yet. */
  const isLive = (id: string) => props.running && drawn().filter((b) => b.kind !== "changed" && b.kind !== "plan").at(-1)?.id === id;
  return (
    <View testID={props.testID} class="gap-4">
      <Each of={drawn()} key={(b) => b.id}>
        {(block) => {
          const b = block();
          if (b.kind === "steps") {
            const items = () => (block() as Extract<Block, { kind: "steps" }>).items;
            const work = props.work;
            if (work)
              return (
                <>
                  <Each of={work.linesOf(items()) ?? []} key={(at: StepAt) => `${at.turn.id}/${at.step.id}`}>
                    {(at) => <StepDone view={work} at={at()} />}
                  </Each>
                  <If when={work.linesOf(items()) === null}>
                    <Steps id={b.id} items={items()} live={isLive(b.id)} open={isOpen(b.id)} onPress={() => toggle(b.id)} />
                  </If>
                </>
              );
            return <Steps id={b.id} items={items()} live={isLive(b.id)} open={isOpen(b.id)} onPress={() => toggle(b.id)} />;
          }
          if (b.kind === "plan") {
            const points = () => (block() as Extract<Block, { kind: "plan" }>).points;
            const done = () => points().every((point) => point.status === "completed");
            return (
              <Fold
                testID={b.id}
                label={planLine(points())}
                open={isOpen(b.id)}
                onPress={() => toggle(b.id)}
                line={
                  <>
                    <Mark glyph={done() ? "✓" : "○"} tone={done() ? "text-done" : undefined} />
                    <Text class="flex-1 text-body leading-[1.5] text-muted-foreground">{planLine(points())}</Text>
                  </>
                }
              >
                <PlanPoints points={points()} live={false} />
              </Fold>
            );
          }
          if (b.kind === "changed") {
            const files = () => (block() as Extract<Block, { kind: "changed" }>).files;
            if (props.work) return <ChangedLine view={props.work} turn={b.id.slice("changed:".length)} files={files()} />;
            return <ChangedFiles id={b.id} files={files()} isOpen={isOpen} onPress={toggle} />;
          }
          const item = () => (block() as Extract<Block, { kind: "item" }>).item;
          switch (b.item.kind) {
            case "user":
              return (
                <View class="gap-1">
                  <UserLine item={item()} by={by(item())} />
                  {keep(b.id, item)}
                </View>
              );
            case "text":
              return (
                <View class="gap-1">
                  <AgentText item={item()} />
                  {keep(b.id, item)}
                </View>
              );
            case "interrupt":
              return <Answered item={item()} by={by(item())} />;
            case "run":
              return <RunEnd item={item()} agent={props.agent} />;
            case "note":
              return (
                <Text testID={`note-${item().key}`} class={join("text-meta", item().status === "error" ? "text-destructive" : "text-muted-foreground")}>
                  {item().lost ? lostWords(item().lost!, props.agent, props.backups === true) : (item().text ?? "")}
                </Text>
              );
            default:
              return null;
          }
        }}
      </Each>
      <If when={!!plan()}>
        <View testID="plan" accessibilityLabel={planLine(plan()!)} class="gap-1.5">
          <Text class="text-meta text-muted-foreground">{planLine(plan()!)}</Text>
          <PlanPoints points={plan()!} live />
        </View>
      </If>
      <If when={props.running}>
        <View testID="working" class="flex-row items-start">
          <View class="h-5 w-5 justify-center">
            <StatusDot status="working" label="Working" />
          </View>
          <Text testID={now() ? `tool-${now()!.key}` : undefined} class="flex-1 text-body leading-[1.5] text-foreground">
            {now() ? (stepWords(now()!).verb ? `${stepWords(now()!).verb} ` : "") : "Thinking…"}
            <Text class="font-mono text-row">{now() ? stepWords(now()!).what : ""}</Text>
          </Text>
        </View>
      </If>
    </View>
  );
}
