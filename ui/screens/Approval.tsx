// One open approval (standard §6 ApprovalCard): what the agent wants, the command or file in a mono
// block, a risk line, then Deny (secondary) and Allow (primary). With the focus inside the card, A
// allows and D denies. On phones the session shows it as a bottom sheet with full-width 48 px pills
// (`layout="sheet"`); the home lists use the compact layout (title and the two pills).

import type { JSX } from "nsh";
import { signal, Text, View } from "nsh";
import { Button, ButtonRow } from "../components/Button";
import { DiffBlock } from "../components/Transcript";
import { Pill } from "../components/Status";
import { bindKey, keyLabel } from "../config/ui";
import { answer, type InterruptOption } from "../hub";
import { answered, refresh } from "../store";
import { commandOf, type Diff, type Item } from "../transcript";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

const allows = (o: InterruptOption) => /^allow|^approve|^accept/i.test(o.kind ?? "") || /^(allow|approve|yes|accept)/i.test(o.name);
/** Deny first, "Allow always" next, plain Allow last: the primary action ends the row (§5 sketch). */
const rank = (o: InterruptOption) => (!allows(o) ? 0 : /always/i.test(o.kind ?? "") || /always/i.test(o.name) ? 1 : 2);

/** What the card shows about the request: the tool call's command or diff and a risk line. */
export type ApprovalDetail = { command?: string | null; diff?: Diff | null; risk?: string; danger?: boolean; message?: string };

/** The risk line (standard §6): what saying yes lets the agent do, from the tool call's kind. */
export function detailOf(interrupt: Item, tool: Item | undefined, machine: string): ApprovalDetail {
  const command = tool ? commandOf(tool) : null;
  const diff = tool?.diffs?.[0] ?? null;
  const where = machine ? ` on ${machine}` : "";
  const files = tool?.paths?.length ?? tool?.diffs?.length ?? 0;
  const kind = tool?.toolKind ?? (command ? "execute" : interrupt.interruptKind === "approval" ? "" : interrupt.interruptKind);
  let risk = "The agent waits until someone answers.";
  let danger = false;
  if (kind === "execute") {
    danger = /\b(rm|sudo|chmod|chown|dd|mkfs|drop|truncate|deploy|push|reset)\b/i.test(command ?? "");
    risk = danger ? `Runs a command${where} that can delete or change data.` : `Runs a command${where}.`;
  } else if (kind === "edit" || diff) {
    risk = `Changes ${files > 1 ? `${files} files` : "a file"}${where}.`;
  } else if (kind === "delete") {
    danger = true;
    risk = `Deletes ${files > 1 ? `${files} files` : "a file"}${where}.`;
  } else if (kind === "move") {
    risk = `Moves files${where}.`;
  } else if (kind === "fetch") {
    risk = "Reaches the network.";
  }
  return { command, diff, risk, danger, message: interrupt.message };
}

export function Approval(props: {
  threadId: string;
  interruptId: string;
  title: string;
  options: InterruptOption[];
  detail?: ApprovalDetail;
  layout?: "card" | "sheet" | "compact";
  /** The sheet closes once an answer went through. */
  onAnswered?: () => void;
  class?: string;
}) {
  const note = signal("");
  const busy = signal(false);
  const done = signal(false);
  const layout = () => props.layout ?? "card";
  const ordered = () => [...props.options].sort((a, b) => rank(a) - rank(b));
  const primary = () => ordered().filter(allows).at(-1);
  const deny = () => ordered().find((o) => !allows(o));
  const choose = async (option: InterruptOption | undefined) => {
    if (!option || busy() || done()) return;
    busy.set(true);
    note.set("Sending…");
    const said = await answer(props.threadId, props.interruptId, option);
    note.set(said);
    answered.set(said);
    const ok = !said.startsWith("Could not") && !said.startsWith("No connection");
    done.set(ok);
    busy.set(false);
    if (ok) props.onAnswered?.();
    void refresh();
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

  const buttons = (): JSX.Element =>
    layout() === "sheet" ? (
      <View class="gap-2 pt-1">
        <Each of={ordered()}>
          {(option) => (
            <Button
              testID={`answer-${props.interruptId}-${option().option_id}`}
              label={option().name}
              size="lg"
              block
              class="h-12 text-input"
              variant={option() === primary() ? "primary" : "secondary"}
              disabled={busy() || done()}
              onPress={() => void choose(option())}
            />
          )}
        </Each>
      </View>
    ) : (
      <ButtonRow class={layout() === "card" ? "justify-end" : undefined}>
        <Each of={ordered()}>
          {(option) => (
            <Button
              testID={`answer-${props.interruptId}-${option().option_id}`}
              label={option().name}
              size="sm"
              hint={layout() === "card" ? hintOf(option()) : undefined}
              variant={option() === primary() ? "primary" : "secondary"}
              disabled={busy() || done()}
              onPress={() => void choose(option())}
            />
          )}
        </Each>
      </ButtonRow>
    );

  return (
    <View
      testID={`approval-${props.interruptId}`}
      onFocusIn={focusIn}
      onFocusOut={focusOut}
      accessibilityLabel={layout() === "compact" ? undefined : `Approval: ${props.title}`}
      class={join(
        layout() === "card" && "gap-3 rounded-lg border border-border bg-card p-4",
        layout() === "sheet" && "gap-3",
        layout() === "compact" && "gap-2",
        props.class,
      )}
    >
      <If when={layout() !== "compact"}>
        <View class="flex-row items-center gap-2">
          <Pill label="Waiting for you" />
          <Text class="text-meta text-muted-foreground">The agent asks</Text>
        </View>
      </If>
      <If when={props.title}>
        <Text
          class={join(
            "text-foreground",
            layout() === "compact" ? "text-body" : "text-input font-semibold leading-[1.3] tracking-[-0.01em]",
          )}
        >
          {props.title}
        </Text>
      </If>
      <If when={layout() !== "compact" && props.detail?.message && props.detail.message !== props.title}>
        <Text class="text-body text-muted-foreground">{props.detail!.message}</Text>
      </If>
      <If when={layout() !== "compact" && props.detail?.command}>
        <View class="rounded-md border border-border bg-background px-3 py-2">
          <Text testID={`command-${props.interruptId}`} class="font-mono text-row leading-[1.5] text-foreground">
            {`$ ${props.detail!.command}`}
          </Text>
        </View>
      </If>
      <If when={layout() !== "compact" && !props.detail?.command && props.detail?.diff}>
        <DiffBlock diff={props.detail!.diff!} max={12} />
      </If>
      <If when={layout() !== "compact" && props.detail?.risk}>
        <Text testID={`risk-${props.interruptId}`} class={join("text-meta", props.detail?.danger ? "text-destructive" : "text-muted-foreground")}>
          {props.detail!.risk}
        </Text>
      </If>
      {buttons()}
      <If when={note()}>
        <Text class="text-meta text-muted-foreground">{note()}</Text>
      </If>
    </View>
  );
}
