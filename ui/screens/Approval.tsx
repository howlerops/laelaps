// One open question (standard §6 Question): what the agent wants to do, the command or file, what it
// means, then the answers as whole sentences, in the app's only gold frame. In a task it stands where
// a message is typed, so typing something else instead is part of it. With the focus inside, A says
// yes once and D says no.

import { platform, Scroll, signal, Text, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { DiffBlock } from "../components/Transcript";
import { bindKey, focused, keyLabel } from "../config/ui";
import { answer, type InterruptOption } from "../hub";
import { answered, refresh } from "../store";
import { allows, choiceOf, commandOf, type Diff, type Item, rank } from "../transcript";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

const isLong = (command: string) => command.length > 300 || command.split("\n").length > 6;

/** What the frame shows about the request: its question, the tool call's command or diff, and what
 * a yes means. */
export type ApprovalDetail = { ask?: string; command?: string | null; diff?: Diff | null; risk?: string; danger?: boolean; message?: string; /** The question says it all: the agent's own name for the step stays out. */ plain?: boolean; /** It stays in a copy that can be thrown away: Focused shows the command on a press. */ fold?: boolean };

/** Where a task in the cloud works, in words. */
export const OWN_COPY = "in this task's own copy";

/** What a yes lets the agent do, from the tool call's kind; `where` is where it works, in words
 * ("in this task's own copy", "on macbook"). */
export function detailOf(interrupt: Item, tool: Item | undefined, where: string): ApprovalDetail {
  const command = tool ? commandOf(tool) : null;
  const diff = tool?.diffs?.[0] ?? null;
  const at = where ? ` ${where}` : "";
  const files = tool?.paths?.length ?? tool?.diffs?.length ?? 0;
  const them = files > 1 ? `these ${files} files` : "this file";
  const kind = tool?.toolKind ?? (command ? "execute" : interrupt.interruptKind === "approval" ? "" : interrupt.interruptKind);
  let ask: string | undefined;
  let risk = "It waits here until you answer.";
  let danger = false;
  // M4-014e: AGENTS.md and CLAUDE.md steer every later task in the repo; a no-questions
  // workspace still asks for each change, and no answer is a no.
  const steering = [...(tool?.paths ?? []), ...(tool?.diffs ?? []).map((d) => d.path)].find((p) =>
    /(^|[\\/])(agents|claude)\.md$/i.test(p),
  );
  if (steering && kind !== "read") {
    const name = steering.split(/[\\/]/).pop() ?? steering;
    return {
      ask: `Let the agent change ${name}?`,
      command,
      diff,
      risk: `${name} guides every later task in this repo. Nothing is written without your yes, and no answer in 10 minutes is a no.`,
      danger: false,
      message: interrupt.message,
    };
  }
  if (kind === "execute") {
    danger = /\b(rm|sudo|chmod|chown|dd|mkfs|drop|truncate|deploy|push|reset)\b/i.test(command ?? "");
    ask = "Run this command?";
    risk = danger ? `This can delete or change things${at}.` : `It runs${at}.`;
  } else if (kind === "edit" || diff) {
    ask = `Change ${them}?`;
    risk = `The change is made${at}.`;
  } else if (kind === "delete") {
    danger = true;
    ask = `Delete ${them}?`;
    risk = `Deleted${at}.`;
  } else if (kind === "move") {
    ask = "Move these files?";
    risk = `Moved${at}.`;
  } else if (kind === "fetch") {
    ask = "Open this web page?";
    risk = "It reaches the internet.";
  }
  return { ask, command, diff, risk, danger, message: interrupt.message, fold: where === OWN_COPY && !danger };
}

export function Approval(props: {
  threadId: string;
  interruptId: string;
  title: string;
  options: InterruptOption[];
  detail?: ApprovalDetail;
  /** Says no, then sends what was typed instead; without it there is nothing to type. */
  onInstead?: (text: string) => void;
  class?: string;
}) {
  const note = signal("");
  const busy = signal(false);
  const done = signal(false);
  const instead = signal("");
  /** Focused (IDEA-028) says what a yes does, and shows the command or the change on a press. Only what
   * stays in the task's own copy: on a computer of theirs, and where it can delete things, it shows. */
  const looked = signal(false);
  const exact = () => !focused() || looked() || !props.detail?.fold;
  const ordered = () => [...props.options].sort((a, b) => rank(a) - rank(b));
  const primary = () => ordered().find(allows);
  const deny = () => ordered().find((o) => !allows(o));
  const choose = async (option: InterruptOption | undefined): Promise<boolean> => {
    if (!option || busy() || done()) return false;
    busy.set(true);
    note.set("Sending…");
    const said = (await answer(props.threadId, props.interruptId, option)).replace(/^Sent: .*$/, `Sent: ${choiceOf(option, props.options)}`);
    note.set(said);
    answered.set(said);
    const ok = !said.startsWith("Could not") && !said.startsWith("No connection");
    done.set(ok);
    busy.set(false);
    void refresh();
    return ok;
  };
  const sendInstead = async () => {
    const text = instead().trim();
    if (!text || !props.onInstead) return;
    if (await choose(deny())) props.onInstead(text);
  };
  // A / D while the focus is inside the card (keymap: "allow", "deny"); never while typing.
  let unbind: (() => void)[] = [];
  const focusIn = () => {
    unbind.forEach((u) => u());
    unbind = [
      bindKey("session.approve", () => void choose(primary()), { when: "notEditing" }),
      bindKey("session.deny", () => void choose(deny()), { when: "notEditing" }),
    ];
  };
  const focusOut = () => {
    unbind.forEach((u) => u());
    unbind = [];
  };
  const hintOf = (o: InterruptOption) => (o === primary() ? keyLabel("session.approve").toUpperCase() : o === deny() ? keyLabel("session.deny").toUpperCase() : undefined);

  return (
    <View
      testID={`approval-${props.interruptId}`}
      onFocusIn={focusIn}
      onFocusOut={focusOut}
      accessibilityLabel={`Question: ${props.detail?.ask ?? props.title}`}
      class={join("gap-3 rounded-md border-2 border-attention bg-background p-4", props.class)}
    >
      <Text role="header" class="text-input font-semibold leading-[1.3] text-foreground">
        {props.detail?.ask ?? props.title}
      </Text>
      <If when={props.detail?.message && props.detail.message !== props.title}>
        <Text class="text-body leading-[1.45] text-muted-foreground">{props.detail!.message}</Text>
      </If>
      <If when={!exact()}>
        <BaseButton
          testID={`exact-${props.interruptId}`}
          onPress={() => looked.set(true)}
          class="min-h-9 self-start justify-center rounded-sm hover:underline focus-visible:outline-2 focus-visible:outline-ring max-wide:min-h-11"
        >
          <Text class="text-row text-muted-foreground underline">Show exactly what it does</Text>
        </BaseButton>
      </If>
      <If when={exact() && props.detail?.command}>
        {/* A long command scrolls in its own box, so the answers stay in reach. */}
        <Scroll class={join("rounded-sm bg-card", isLong(props.detail!.command!) && "h-40")}>
          <Text testID={`command-${props.interruptId}`} class="px-3 py-2 font-mono text-row leading-[1.5] text-foreground">
            {props.detail!.command}
          </Text>
        </Scroll>
      </If>
      <If when={exact() && !!props.detail?.ask && !props.detail?.command && !props.detail?.diff && !props.detail?.plain}>
        <Text class="font-mono text-row leading-[1.5] text-foreground">{props.title}</Text>
      </If>
      <If when={exact() && !props.detail?.command && props.detail?.diff}>
        <DiffBlock diff={props.detail!.diff!} max={8} />
      </If>
      <If when={props.detail?.risk}>
        <Text testID={`risk-${props.interruptId}`} class={join("text-row", props.detail?.danger ? "text-destructive" : "text-muted-foreground")}>
          {props.detail!.risk}
        </Text>
      </If>
      <View class="-mx-2">
        <Each of={ordered()} key={(o) => o.option_id}>
          {(option) => (
            <BaseButton
              testID={`answer-${props.interruptId}-${option().option_id}`}
              accessibilityLabel={choiceOf(option(), props.options)}
              disabled={busy() || done()}
              onPress={() => void choose(option())}
              class={join(
                "min-h-9 flex-row items-center gap-2 rounded-sm px-2 py-1 hover:bg-accent active:bg-accent disabled:opacity-40 max-wide:min-h-12",
                "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring",
                option() === primary() && "bg-accent",
              )}
            >
              <Text class="w-4 font-mono text-body text-attention">{option() === primary() ? "❯" : ""}</Text>
              <Text class={join("flex-1 text-body text-foreground max-wide:text-input", option() === primary() && "font-semibold")}>{choiceOf(option(), props.options)}</Text>
              <If when={platform.desktop && !!hintOf(option())}>
                <Text class="font-mono text-meta text-muted-foreground">{hintOf(option())}</Text>
              </If>
            </BaseButton>
          )}
        </Each>
      </View>
      <If when={!!props.onInstead && !!deny()}>
        <View class="border-t border-border pt-2">
          <Input
            testID={`instead-${props.interruptId}`}
            value={instead()}
            onChange={(e: { value: string }) => instead.set(e.value)}
            onSubmit={() => void sendInstead()}
            placeholder="Or type what to do instead"
            accessibilityLabel="What to do instead"
            class="h-9 text-body text-foreground placeholder:text-muted-foreground max-wide:h-11 max-wide:text-input"
          />
        </View>
      </If>
      <If when={note()}>
        <Text class="text-meta text-muted-foreground">{note()}</Text>
      </If>
    </View>
  );
}
