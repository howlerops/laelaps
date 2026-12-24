// The transcript (standard §6 Transcript): agent output in Geist Mono 13. Each turn reads as Claude
// Code's does: the prompt after a `❯`, then a mark per reply and tool call (its command, its
// diff on `diff-add` / `diff-del`, its output under it), then a muted "Worked for 85s" footer.
// Open approvals are drawn by the screen (`approval`), so the session decides inline card or sheet.

import type { JSX } from "nsh";
import { computed, Text, untracked, View } from "nsh";
import { TextView } from "nsh/base";
import { commandOf, type Diff, diffLines, footerOf, type Item, lineOf, outcomeOf } from "../transcript";
import { StatusDot } from "./Status";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

/** The most lines a diff or an output shows before "N more lines". */
const MAX_DIFF = 40;
const MAX_OUTPUT = 8;

const MONO = "font-mono text-row leading-[1.5]";

/** The left column of a line: a glyph in a fixed-width gutter, so the text after it aligns. */
function Gutter(props: { glyph: string; tone?: string }) {
  return <Text class={join(MONO, "w-5 shrink-0", props.tone ?? "text-muted-foreground")}>{props.glyph}</Text>;
}

/** A tool call's mark and its colour: ✓ green once done, ✗ red when it failed, • while it goes on. */
const toolGlyph = (status: string | undefined) => (status === "completed" ? "✓" : status === "failed" ? "✗" : "•");
const toolTone = (status: string | undefined) =>
  status === "completed" ? "text-done" : status === "failed" ? "text-destructive" : status === "in_progress" ? "text-foreground" : "text-muted-foreground";

function UserLine(props: { item: Item }) {
  return (
    <View testID={`msg-${props.item.key}`} accessibilityLabel={lineOf(props.item) ?? undefined} class="gap-1.5 border-l-4 border-attention bg-raised px-3 py-2">
      <If when={props.item.text}>
        <View class="flex-row">
          <Gutter glyph="❯" tone="text-attention" />
          <Text class={join(MONO, "flex-1 text-foreground")}>{props.item.text}</Text>
        </View>
      </If>
      <If when={(props.item.files ?? []).length > 0}>
        <View class="flex-row flex-wrap gap-1.5 pl-5">
          <Each of={props.item.files ?? []}>
            {(name) => (
              <View class="h-6 flex-row items-center rounded-sm border border-border bg-raised px-2">
                <Text class="font-mono text-meta text-muted-foreground">{name()}</Text>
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
    <View testID={`msg-${props.item.key}`} accessibilityLabel={lineOf(props.item) ?? undefined} class="flex-row">
      <Gutter glyph="" />
      <TextView
        markdown={props.item.text ?? ""}
        class={join(MONO, "flex-1 gap-2 text-foreground")}
        classes={{
          paragraph: "font-mono text-row leading-[1.5]",
          heading: "font-mono text-row font-semibold text-foreground",
          code: "rounded-sm bg-card px-1 font-mono text-row",
          codeBlock: "rounded-md border border-border bg-card",
          codeBlockCode: "p-3 font-mono text-row",
          listItem: "font-mono text-row",
          link: "text-link underline",
        }}
      />
    </View>
  );
}

function Reasoning(props: { item: Item }) {
  return (
    <View class="flex-row">
      <Gutter glyph="" />
      <Text class={join(MONO, "flex-1 italic text-muted-foreground")}>
        {props.item.text || "Thinking…"}
      </Text>
    </View>
  );
}

/** A diff (standard §6): the path, then the changed lines on `diff-add` / `diff-del`. */
export function DiffBlock(props: { diff: Diff; max?: number }) {
  const lines = () => diffLines(props.diff.oldText, props.diff.newText);
  const max = () => props.max ?? MAX_DIFF;
  const shown = () => lines().slice(0, max());
  const added = () => lines().filter((l) => l.op === "+").length;
  const removed = () => lines().filter((l) => l.op === "-").length;
  return (
    <View testID={`diff-${props.diff.path}`} class="overflow-hidden rounded-md border border-border">
      <View class="flex-row items-center gap-2 border-b border-border bg-card px-3 py-1">
        <Text class="flex-1 font-mono text-meta text-muted-foreground truncate">{props.diff.path}</Text>
        <Text class="font-mono text-meta text-done">{`+${added()}`}</Text>
        <Text class="font-mono text-meta text-destructive">{`-${removed()}`}</Text>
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
        <Text class="border-t border-border px-3 py-1 font-mono text-meta text-muted-foreground">{`${lines().length - max()} more lines`}</Text>
      </If>
    </View>
  );
}

/** The last lines of a text, with "… N more lines" above them when cut. */
function Tail(props: { text: string; max?: number }) {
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

function ToolCall(props: { item: Item }) {
  const command = () => commandOf(props.item);
  return (
    <View testID={`tool-${props.item.key}`} accessibilityLabel={lineOf(props.item) ?? undefined} class="gap-1">
      <View class="flex-row">
        <Gutter glyph={toolGlyph(props.item.status)} tone={toolTone(props.item.status)} />
        <Text class={join(MONO, "flex-1 font-medium text-foreground")}>{props.item.title ?? props.item.key}</Text>
        <If when={props.item.status === "failed"}>
          <Text class={join(MONO, "text-destructive")}>Failed</Text>
        </If>
      </View>
      <View class="gap-1.5 pl-5">
        <If when={command() && command() !== props.item.title}>
          <View class="flex-row">
            <Gutter glyph="" />
            <Text class={join(MONO, "flex-1 text-muted-foreground")}>{`$ ${command()}`}</Text>
          </View>
        </If>
        <Each of={props.item.diffs ?? []} key={(d) => d.path}>
          {(diff) => <DiffBlock diff={diff()} />}
        </Each>
        <If when={props.item.output}>
          <View class="flex-row">
            <Gutter glyph="" />
            <View class="flex-1">
              <Tail text={props.item.output!} />
            </View>
          </View>
        </If>
        <If when={props.item.result && !props.item.output && (props.item.diffs ?? []).length === 0}>
          <View class="flex-row">
            <Gutter glyph="" />
            <View class="flex-1">
              <Tail text={props.item.result!} max={3} />
            </View>
          </View>
        </If>
      </View>
    </View>
  );
}

/** An approval that was answered: a muted line with what was chosen. */
function Answered(props: { item: Item }) {
  return (
    <View testID={`answered-${props.item.key}`} class="flex-row">
      <Gutter glyph="✓" tone="text-attention" />
      <Text class={join(MONO, "flex-1 text-muted-foreground")}>{props.item.title ?? "Approval"}</Text>
      <Text class={join(MONO, "text-foreground")}>{outcomeOf(props.item)}</Text>
    </View>
  );
}

function Footer(props: { item: Item }) {
  const tone = () =>
    props.item.status === "interrupted" ? "text-attention" : props.item.status === "error" ? "text-destructive" : "text-muted-foreground";
  return (
    <View class="flex-row items-center gap-2 pb-2 pl-5">
      <Text class={join("font-mono text-meta", tone())}>{footerOf(props.item)}</Text>
    </View>
  );
}

function Subagent(props: { item: Item }) {
  return (
    <View class="flex-row">
      <Gutter glyph={props.item.status === "error" ? "✗" : "•"} tone={props.item.status === "error" ? "text-destructive" : "text-muted-foreground"} />
      <Text class={join(MONO, "flex-1 text-foreground")}>{`Subagent ${props.item.name ?? props.item.key}`}</Text>
      <Text class={join(MONO, "text-muted-foreground")}>{props.item.status === "running" ? "working" : props.item.status ?? ""}</Text>
    </View>
  );
}

/** The items of a session, in order; `approval` draws each open approval. */
export function Transcript(props: { items: Item[]; running: boolean; approval: (item: Item) => JSX.Element; testID?: string }) {
  return (
    <View testID={props.testID} class="gap-3">
      <Each of={props.items} key={(item) => item.id}>
        {(item) => {
          const it = item();
          switch (it.kind) {
            case "user":
              return <UserLine item={item()} />;
            case "text":
              return <AgentText item={item()} />;
            case "reasoning":
              return <Reasoning item={item()} />;
            case "tool":
              return <ToolCall item={item()} />;
            case "interrupt": {
              // Drawn again only when it is answered, so a card's buttons stay put under a press.
              const done = computed(() => !!item().outcome);
              return <>{() => (done() ? untracked(() => <Answered item={item()} />) : untracked(() => props.approval(item())))}</>;
            }
            case "run": {
              const going = computed(() => item().status === "running");
              return <>{() => (going() ? null : <Footer item={item()} />)}</>;
            }
            case "subagent":
              return <Subagent item={item()} />;
            default:
              return null;
          }
        }}
      </Each>
      <If when={props.running}>
        <View testID="working" class="flex-row items-center gap-1">
          <View class="w-5">
            <StatusDot status="working" label="Working" />
          </View>
          <Text class={join(MONO, "text-muted-foreground")}>Working…</Text>
        </View>
      </If>
    </View>
  );
}
