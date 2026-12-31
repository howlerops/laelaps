// A task's steps and files (docs/ux/steps.md): what it did, why and with which tools, then the files it
// changed, the ones worth reading first. The same body is the panel beside the conversation and, where
// there is no room for one, a page; an opened file stands where the conversation is. Every row that has a
// chevron opens on one press, and by the arrow keys. State and counts are workview.ts's.

import type { JSX } from "nsh";
import { keymap, platform, safeArea, Scroll, signal, Text, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { withoutShared } from "../filekinds";
import { type Changed, countLines, type DiffLine, diffLines, isGoing, type Item, stepWords } from "../transcript";
import { cachedHunks, clip, type FileGroups, foldedLine, lookedLine, notFixed, type Ran, ranLine, type StepState, whereLine, type WorkStep, type WorkTurn } from "../worksteps";
import { PART, type StepAt, type WorkView } from "../workview";
import { Icon, IconButton } from "./Button";
import { isWide } from "./Shell";
import { StatusDot } from "./Status";
import { Tail } from "./Transcript";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";
const terminal = platform.idiom === "terminal";
/** A row: 32 px, 44 for a thumb, one line of a terminal. */
const ROW = terminal ? "" : "min-h-8 py-1.5 max-wide:min-h-11 max-wide:py-2.5";
const WORDS = "text-row leading-[1.45] max-wide:text-body";
const num = (n: number) => n.toLocaleString("en-US");
const many = (n: number, one: string, more = `${one}s`) => `${num(n)} ${n === 1 ? one : more}`;

const MARK: Record<StepState, { glyph: string; tone: string; words: string }> = {
  done: { glyph: "✓", tone: "text-done", words: "Done" },
  working: { glyph: "◐", tone: "text-working", words: "Working" },
  failed: { glyph: "✗", tone: "text-destructive", words: "Failed" },
  stopped: { glyph: "■", tone: "text-muted-foreground", words: "Stopped" },
  next: { glyph: " ", tone: "text-muted-foreground", words: "Not begun" },
};

export function StepMark(props: { state: StepState }) {
  // The half circle is drawn, as in every list: the typeface has none.
  if (!terminal)
    return (
      <View class="h-5 w-4 shrink-0 justify-center">
        {() =>
          props.state === "working" ? (
            <StatusDot status="working" label={MARK.working.words} />
          ) : (
            <Text accessibilityLabel={MARK[props.state].words} class={join("font-mono text-row leading-none", MARK[props.state].tone)}>
              {MARK[props.state].glyph}
            </Text>
          )
        }
      </View>
    );
  return (
    <Text accessibilityLabel={MARK[props.state].words} class={join("w-4 shrink-0 font-mono text-row leading-[1.45]", MARK[props.state].tone)}>
      {MARK[props.state].glyph}
    </Text>
  );
}

/** "+78 −45". */
export function Counts(props: { added: number; removed: number }) {
  return (
    <View class="shrink-0 flex-row gap-1.5">
      <If when={props.added > 0}>
        <Text class="font-mono text-meta leading-[1.6] text-done">{`+${num(props.added)}`}</Text>
      </If>
      <If when={props.removed > 0}>
        <Text class="font-mono text-meta leading-[1.6] text-destructive">{`−${num(props.removed)}`}</Text>
      </If>
    </View>
  );
}

// ---- the keys ---------------------------------------------------------------------------------
// Up and Down go from row to row, Right or Return opens one, Left closes it, / goes to the search.

type Row = { focus?: () => void };
type Keys = {
  add: (id: string, row: Row | null, open?: { is: () => boolean; press: () => void }) => void;
  at: (id: string) => void;
  focusIn: () => void;
  focusOut: () => void;
  focus: (id: string) => void;
};

/** `order`: the ids of the rows on the page, top to bottom. */
function rowKeys(order: () => string[], find: () => void): Keys {
  const rows = new Map<string, Row>();
  const opens = new Map<string, { is: () => boolean; press: () => void }>();
  let current: string | null = null;
  let unbind: (() => void) | null = null;
  const focus = (id: string) => {
    try {
      rows.get(id)?.focus?.();
      current = id;
    } catch {
      rows.delete(id);
    }
  };
  const go = (by: number) => {
    const ids = order().filter((id) => rows.has(id));
    const next = ids[Math.max(0, Math.min(ids.length - 1, (current ? ids.indexOf(current) : -1) + by))];
    if (next) focus(next);
  };
  const turn = (open: boolean) => {
    const row = current ? opens.get(current) : undefined;
    if (row && row.is() !== open) row.press();
  };
  return {
    add: (id, row, open) => {
      if (row) rows.set(id, row);
      else rows.delete(id);
      if (row && open) opens.set(id, open);
      else opens.delete(id);
    },
    at: (id) => {
      current = id;
    },
    focus,
    focusIn: () => {
      unbind?.();
      unbind = keymap.bind({ down: () => go(1), up: () => go(-1), right: () => turn(true), left: () => turn(false), "/": find }, { repeat: true, when: "notEditing" });
    },
    focusOut: () => {
      unbind?.();
      unbind = null;
    },
  };
}

/** One row that does something: all of it is the button. */
function PressRow(props: { id: string; keys: Keys; label: string; onPress: () => void; /** It opens in place. */ open?: () => boolean; testID?: string; class?: string; selected?: boolean; children?: JSX.Element }) {
  return (
    <View onFocusIn={() => props.keys.at(props.id)}>
      <BaseButton
        testID={props.testID}
        ref={(r: unknown) => props.keys.add(props.id, r as Row | null, props.open ? { is: props.open, press: () => props.onPress() } : { is: () => false, press: () => props.onPress() })}
        selected={props.selected}
        accessibilityLabel={props.open ? `${props.label}. ${props.open() ? "Close" : "Open"}` : props.label}
        onPress={() => {
          // The keys go on from the row that was pressed, also where a click leaves the focus where it was.
          props.keys.focus(props.id);
          props.onPress();
        }}
        class={join("flex-row items-start gap-2 rounded-sm px-2 hover:bg-accent/60 active:bg-accent selected:bg-accent", ROW, FOCUS, props.class)}
      >
        {props.children}
      </BaseButton>
    </View>
  );
}

const Chevron = (props: { open?: boolean }) => (
  <View class={terminal ? "shrink-0" : "h-5 w-4 shrink-0 items-center justify-center"}>
    <Icon name={props.open ? "chevron-down" : "chevron"} tone="muted-foreground" class="size-3.5" />
  </View>
);

// ---- inside a step ----------------------------------------------------------------------------

const KEY = "w-16 shrink-0 text-row leading-[1.45] text-muted-foreground max-wide:text-body";

const numbered = <T,>(list: T[]) => list.map((it, i) => ({ it, n: i + 1 }));

/** What a call did, on a line. */
function CallLine(props: { view: WorkView; item: Item }) {
  return (
    <Text class="text-meta leading-[1.5] text-muted-foreground max-wide:text-row">
      {stepWords(props.item).verb ? `${stepWords(props.item).verb} ` : ""}
      <Text class="font-mono">{clip(props.view.short(stepWords(props.item).what), 160)}</Text>
    </Text>
  );
}

/** Each run of a command, with the end of what it printed. */
function Tries(props: { ran: Ran }) {
  const words = (item: Item) => (isGoing(item) ? "running" : item.status === "failed" ? "failed" : "passed");
  return (
    <Each of={numbered(props.ran.items)} key={(t) => t.it.id}>
      {(t) => (
        <View class="gap-1 pb-1.5">
          <If when={props.ran.items.length > 1 || !(t().it.output || t().it.result)}>
            <Text class={join("text-meta leading-[1.5]", t().it.status === "failed" ? "text-destructive" : "text-muted-foreground")}>
              {props.ran.items.length > 1 ? `Try ${t().n}, ${words(t().it)}` : "It printed nothing."}
            </Text>
          </If>
          <If when={!!(t().it.output || t().it.result)}>
            <View class="rounded-sm bg-raised px-2 py-1">
              <Tail text={(t().it.output || t().it.result) ?? ""} />
            </View>
          </If>
        </View>
      )}
    </Each>
  );
}

/** How long the call going on has been at it. */
const since = (item: Item, now: number): string => {
  const s = item.at ? Math.max(0, Math.round((now - Date.parse(item.at)) / 1000)) : 0;
  if (s < 1 || !Number.isFinite(s)) return "";
  if (s < 60) return `${s}s`;
  return s < 3600 ? `${Math.floor(s / 60)}m ${s % 60}s` : `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
};

function StepInside(props: { view: WorkView; keys: Keys; turn: WorkTurn; step: WorkStep; now: number }) {
  const v = props.view;
  const id = () => v.idOf(props.turn, props.step);
  /** A line with what kind of tool on the left, that opens to what is under it. */
  const Part = (part: { name: string; kind: string; label: string; children?: JSX.Element; under: () => JSX.Element }) => {
    const key = () => `${id()}:${part.name}`;
    return (
      <View>
        <PressRow id={key()} keys={props.keys} testID={`part-${part.name}`} label={part.label} open={() => v.isOpen(key())} onPress={() => v.toggle(key())}>
          <Text class={KEY}>{part.kind}</Text>
          <View class="flex-1">{part.children}</View>
          <Chevron open={v.isOpen(key())} />
        </PressRow>
        <If when={v.isOpen(key())}>
          <View class="gap-1 pb-1 pl-[72px] pr-2">{part.under()}</View>
        </If>
      </View>
    );
  };
  const groups = () => v.groupsOf(id(), props.step.changed);
  const changedWords = (g: FileGroups) => `${num(g.kinds.read.length)} to read${g.count > g.kinds.read.length ? `, ${num(g.count - g.kinds.read.length)} folded` : ""}`;
  /** What "Now" says already is not a run yet. */
  const ran = () => props.step.ran.filter((r) => !(r.items.length === 1 && r.items[0]!.id === props.step.now?.id));
  /** More than two are one row, the failed ones first in it. */
  const byResult = () => [...ran()].sort((a, b) => Number(b.last === "failed") - Number(a.last === "failed"));
  const RanPart = (part: { ran: Ran; at: number }) => (
    <Part
      name={`ran-${part.at}`}
      kind={part.at === 1 ? "Ran" : ""}
      label={`Ran ${part.ran.command} ${ranLine(part.ran)}`}
      under={() => <Tries ran={part.ran} />}
    >
      <Text class="font-mono text-meta leading-[1.6] text-foreground">{clip(part.ran.command, 120)}</Text>
      <If when={!!ranLine(part.ran)}>
        <Text class={join("text-meta leading-[1.5]", part.ran.last === "failed" ? "text-destructive" : "text-muted-foreground")}>{ranLine(part.ran)}</Text>
      </If>
    </Part>
  );
  const list = (items: Item[]) => {
    const key = () => `${id()}:all:${items[0]?.id}`;
    return (
      <>
        <Each of={v.isOpen(key()) ? items : items.slice(0, 12)} key={(item) => item.id}>
          {(item) => <CallLine view={v} item={item()} />}
        </Each>
        <If when={items.length > 12 && !v.isOpen(key())}>
          <PressRow id={key()} keys={props.keys} label={`${items.length - 12} more`} onPress={() => v.toggle(key())} class="-ml-2">
            <Text class="text-meta text-muted-foreground">{`${items.length - 12} more`}</Text>
          </PressRow>
        </If>
      </>
    );
  };
  return (
    <View class="pb-1.5 pl-5">
      <If when={!!props.step.why || props.step.from !== "words"}>
        <Text testID="step-why" class={join("px-2 pb-1.5 text-muted-foreground", WORDS)}>{props.step.why || "No reason given"}</Text>
      </If>
      <If when={props.step.looked.length > 0}>
        <Part name="looked" kind="Looked" label={`Looked: ${lookedLine(props.step.looked)}`} under={() => list(props.step.looked)}>
          <Text class={join("text-foreground", WORDS)}>{lookedLine(props.step.looked)}</Text>
        </Part>
      </If>
      <If when={props.step.changed.length > 0}>
        <PressRow
          id={`${id()}:changed`}
          keys={props.keys}
          testID="part-changed"
          label={`Changed: ${changedWords(groups())}. See the files`}
          onPress={() => (props.step.changed.length === 1 ? v.openFile(props.step.changed[0]!.path) : v.showFiles({ turn: props.turn.id, step: props.step.id }))}
        >
          <Text class={KEY}>Changed</Text>
          <View class="flex-1">
            <Text class={join("text-foreground", WORDS)}>{changedWords(groups())}</Text>
            <If when={props.step.unlisted > 0}>
              <Text class={join("text-muted-foreground", WORDS)}>{`and ${num(props.step.unlisted)} more, not listed`}</Text>
            </If>
            <Counts added={groups().added} removed={groups().removed} />
          </View>
          <Chevron />
        </PressRow>
      </If>
      <If when={ran().length > 0 && ran().length <= 2}>
        <Each of={numbered(ran())} key={(r) => r.it.command}>
          {(r) => <RanPart ran={r().it} at={r().n} />}
        </Each>
      </If>
      <If when={ran().length > 2}>
        <Part
          name="ran"
          kind="Ran"
          label={`Ran ${many(ran().length, "command")}${notFixed(props.step) > 0 ? `, ${notFixed(props.step)} failed` : ""}`}
          under={() => (
            <Each of={byResult()} key={(r) => r.command}>
              {(r) => {
                const key = () => `${id()}:cmd:${r().command}`;
                return (
                  <View class="-ml-2">
                    <PressRow id={key()} keys={props.keys} label={`${r().command} ${ranLine(r())}`} open={() => v.isOpen(key())} onPress={() => v.toggle(key())}>
                      <View class="flex-1">
                        <Text class="font-mono text-meta leading-[1.6] text-foreground">{clip(r().command, 120)}</Text>
                        <If when={!!ranLine(r())}>
                          <Text class={join("text-meta leading-[1.5]", r().last === "failed" ? "text-destructive" : "text-muted-foreground")}>{ranLine(r())}</Text>
                        </If>
                      </View>
                      <Chevron open={v.isOpen(key())} />
                    </PressRow>
                    <If when={v.isOpen(key())}>
                      <View class="gap-1 pl-2">
                        <Tries ran={r()} />
                      </View>
                    </If>
                  </View>
                );
              }}
            </Each>
          )}
        >
          <Text class={join("text-foreground", WORDS)}>
            {many(ran().length, "command")}
            <Text class="text-destructive">{notFixed(props.step) > 0 ? `, ${notFixed(props.step)} failed` : ""}</Text>
          </Text>
        </Part>
      </If>
      <If when={props.step.used.length > 0}>
        <Part name="used" kind="Used" label={`Used ${many(props.step.used.length, "tool")}`} under={() => list(props.step.used)}>
          <Text class={join("text-foreground", WORDS)}>{clip([...new Set(props.step.used.map((item) => stepWords(item).what))].join(", "), 120)}</Text>
        </Part>
      </If>
      <Each of={numbered(props.step.helpers)} key={(h) => h.it.id}>
        {(h) => (
          <Part
            name={`helper-${h().n}`}
            kind={h().n === 1 ? "Helpers" : ""}
            label={`Helper ${h().it.name ?? stepWords(h().it).what}`}
            under={() => (h().it.result || h().it.output ? <Tail text={(h().it.result || h().it.output) ?? ""} /> : <Text class="text-meta text-muted-foreground">It has said nothing yet.</Text>)}
          >
            <Text class={join("text-foreground", WORDS)}>
              <Text class={h().it.status === "failed" || h().it.status === "error" ? "text-destructive" : isGoing(h().it) || h().it.status === "running" ? undefined : "text-done"}>
                {h().it.status === "failed" || h().it.status === "error" ? "✗ " : isGoing(h().it) || h().it.status === "running" ? "◐ " : "✓ "}
              </Text>
              {clip(h().it.name ?? stepWords(h().it).what, 140)}
            </Text>
          </Part>
        )}
      </Each>
      <If when={props.step.thought.length > 0}>
        <Part
          name="thought"
          kind="Thought"
          label={`Thought ${many(props.step.thought.length, "time")}`}
          under={() => (
            <Each of={props.step.thought} key={(item) => item.id}>
              {(item) => <Text class="text-meta leading-[1.5] text-muted-foreground max-wide:text-row">{item().text ?? ""}</Text>}
            </Each>
          )}
        >
          <Text class={join("text-foreground", WORDS)}>{props.step.thought.length === 1 ? "once" : many(props.step.thought.length, "time")}</Text>
        </Part>
      </If>
      <If when={!!props.step.now}>
        <View testID="step-now" class={join("flex-row items-start gap-2 px-2", ROW)}>
          <Text class={KEY}>Now</Text>
          <Text class="flex-1 text-meta leading-[1.6] text-foreground">
            {props.step.now && stepWords(props.step.now).verb ? `${stepWords(props.step.now).verb} ` : ""}
            <Text class="font-mono">{props.step.now ? clip(v.short(stepWords(props.step.now).what), 120) : ""}</Text>
          </Text>
          <Text class="shrink-0 text-meta leading-[1.6] text-muted-foreground">{props.step.now ? since(props.step.now, props.now) : ""}</Text>
        </View>
      </If>
    </View>
  );
}

// ---- the steps --------------------------------------------------------------------------------

function StepRow(props: { view: WorkView; keys: Keys; turn: WorkTurn; step: WorkStep; /** Its place, from one. */ n: number; now: number }) {
  const v = props.view;
  const open = () => v.stepOpen(props.turn, props.step);
  const id = () => v.idOf(props.turn, props.step);
  const files = () => props.step.changed.length;
  /** A name that says the count already has none after it. */
  const count = () => (files() > 0 && props.step.from !== "did" ? many(files(), "file") : "");
  const bad = () => (open() ? 0 : notFixed(props.step));
  return (
    <View class={join("rounded-md", open() && "bg-card")}>
      {() =>
        props.step.state === "next" ? (
          <View testID="step-next" class={join("flex-row items-start gap-2 px-2", ROW)} accessibilityLabel={`${props.step.name}: not begun`}>
            <StepMark state="next" />
            <Text class={join("flex-1 text-muted-foreground", WORDS)}>{props.step.name}</Text>
          </View>
        ) : (
          <PressRow
            id={id()}
            keys={props.keys}
            testID={`step-row-${props.n}`}
            label={`${props.step.name}: ${MARK[props.step.state].words.toLowerCase()}${count() ? `, ${count()}` : ""}${bad() ? `, ${bad()} failed` : ""}`}
            open={open}
            onPress={() => v.toggle(id(), props.step.state === "working" || props.step.state === "failed")}
          >
            <StepMark state={props.step.state} />
            <Text role="header" class={join("flex-1 text-foreground", WORDS, open() && "font-semibold")}>{props.step.name}</Text>
            <If when={bad() > 0}>
              <Text class="shrink-0 text-meta leading-[1.6] text-destructive">{`${bad()} failed`}</Text>
            </If>
            <If when={!!count()}>
              <Text class="shrink-0 text-meta leading-[1.6] text-muted-foreground">{count()}</Text>
            </If>
            <Chevron open={open()} />
          </PressRow>
        )
      }
      <If when={props.step.state !== "next" && open()}>
        <StepInside view={v} keys={props.keys} turn={props.turn} step={props.step} now={props.now} />
      </If>
    </View>
  );
}

function StepsList(props: { view: WorkView; keys: Keys; agent: string; now: number }) {
  const v = props.view;
  const steps = (turn: () => WorkTurn) => (
    <Each of={numbered(turn().steps)} key={(step) => step.it.id}>
      {(step) => <StepRow view={v} keys={props.keys} turn={turn()} step={step().it} n={step().n} now={props.now} />}
    </Each>
  );
  return (
    <View class="gap-1 px-2 pb-4">
      <If when={!v.running() && v.files().length > 0}>
        <View testID="work-sum" class="px-2 pb-2">
          <View class="flex-row items-center justify-between gap-2">
            <Text class="text-body font-semibold text-foreground">{`${many(v.all().kinds.read.length, "file")} to read`}</Text>
            <Counts added={v.all().added} removed={v.all().removed} />
          </View>
          <Text class={join("text-muted-foreground", WORDS)}>{foldedLine(v.all().kinds)}</Text>
        </View>
      </If>
      <Each of={v.turns().slice(0, -1)} key={(turn) => turn.id}>
        {(turn) => (
          <View>
            <PressRow id={`turn:${turn().id}`} keys={props.keys} testID={`turn-${turn().id}`} label={`${turn().words || "Before your first message"}: ${many(turn().steps.length, "step")}`} open={() => v.isOpen(`turn:${turn().id}`)} onPress={() => v.toggle(`turn:${turn().id}`)}>
              <Text class="w-4 shrink-0 font-mono text-row leading-[1.45] text-attention">❯</Text>
              <Text class={join("flex-1 text-muted-foreground", WORDS)}>{clip(turn().words || "Before your first message", 70)}</Text>
              <Text class="shrink-0 text-meta leading-[1.6] text-muted-foreground">{many(turn().steps.length, "step")}</Text>
              <Chevron open={v.isOpen(`turn:${turn().id}`)} />
            </PressRow>
            <If when={v.isOpen(`turn:${turn().id}`)}>
              <View class="gap-1 pl-3">{steps(turn)}</View>
            </If>
          </View>
        )}
      </Each>
      <If when={v.now().steps.length > 1 && !v.now().steps.some((step) => step.from === "plan")}>
        <Text class={join("px-2 pb-1 text-muted-foreground", WORDS)}>{`${props.agent} made no plan, so a step begins where it spoke.`}</Text>
      </If>
      {steps(() => v.now())}
    </View>
  );
}

// ---- the files --------------------------------------------------------------------------------

const deleted = (file: Changed) => file.gone === true;

/** One file: its folder may be cut, its name never is. */
function FileRow(props: { view: WorkView; keys: Keys; file: Changed; under?: string }) {
  const shown = () => (props.under && props.file.path.startsWith(`${props.under}/`) ? props.file.path.slice(props.under.length + 1) : props.file.path);
  const at = () => shown().lastIndexOf("/") + 1;
  return (
    <PressRow id={`file:${props.file.path}`} keys={props.keys} testID={`file-${props.file.path}`} label={props.file.unseen ? `${props.file.path}: ${props.file.unseen === "new" ? "new, " : ""}no lines sent` : `${props.file.path}: ${props.file.added} added, ${props.file.removed} removed`} selected={props.view.path() === props.file.path} onPress={() => props.view.openFile(props.file.path)}>
      <View class="w-4 shrink-0" />
      <View class="flex-1 flex-row">
        <If when={at() > 0}>
          <Text class="shrink font-mono text-meta leading-[1.6] text-muted-foreground truncate">{shown().slice(0, at())}</Text>
        </If>
        <Text class="max-w-full shrink-0 font-mono text-meta leading-[1.6] text-foreground truncate">{shown().slice(at())}</Text>
      </View>
      <If when={deleted(props.file)}>
        <Text class="shrink-0 text-meta leading-[1.6] text-destructive">deleted</Text>
      </If>
      <If when={!!props.file.from && props.file.diffs.length > 0}>
        <Text class="shrink-0 text-meta leading-[1.6] text-muted-foreground">moved</Text>
      </If>
      <If when={!!props.file.unseen}>
        <Text class="shrink-0 text-meta leading-[1.6] text-muted-foreground">{props.file.unseen === "new" ? "new, no lines sent" : "no lines sent"}</Text>
      </If>
      <Counts added={props.file.added} removed={props.file.removed} />
    </PressRow>
  );
}

const KINDS = [
  ["same", "Same change"],
  ["moved", "Moved"],
  ["generated", "Generated"],
] as const;

const swapWords = (g: FileGroups) => {
  const swap = g.sorted.swaps[0];
  return swap ? `${clip(swap.old, 24)} → ${clip(swap.new, 24)}` : "";
};

function FilesList(props: { view: WorkView; keys: Keys }) {
  const v = props.view;
  const g = () => v.listed();
  const scope = () => v.picked()?.key ?? "all";
  const query = () => v.find().trim().toLowerCase();
  const found = () => (v.picked()?.files ?? v.files()).filter((file) => file.path.toLowerCase().includes(query()));
  const rows = (key: () => string, files: () => Changed[], under?: () => string) => (
    <>
      <Each of={v.isOpen(`more:${key()}`) ? files() : files().slice(0, PART)} key={(file) => file.path}>
        {(file) => <FileRow view={v} keys={props.keys} file={file()} under={under?.()} />}
      </Each>
      <If when={files().length > PART && !v.isOpen(`more:${key()}`)}>
        <PressRow id={`more:${key()}`} keys={props.keys} testID="files-more" label={`${files().length - PART} more`} onPress={() => v.toggle(`more:${key()}`)}>
          <View class="w-4 shrink-0" />
          <Text class={join("text-muted-foreground", WORDS)}>{`${num(files().length - PART)} more`}</Text>
        </PressRow>
      </If>
    </>
  );
  const group = (key: () => string, name: () => string, note: () => string, open: () => boolean, mono: () => boolean, files: () => Changed[], extra?: () => string, under?: () => string) => (
    <View>
      <PressRow id={`group:${key()}`} keys={props.keys} testID={`group-${name()}`} label={`${name()}: ${note()}`} open={() => v.isOpen(key(), open())} onPress={() => v.toggle(key(), open())}>
        <Chevron open={v.isOpen(key(), open())} />
        <Text class={join("flex-1 text-foreground", mono() ? "font-mono text-meta leading-[1.6]" : WORDS)}>{name()}</Text>
        <Text class="shrink-0 text-meta leading-[1.6] text-muted-foreground">{note()}</Text>
      </PressRow>
      <If when={v.isOpen(key(), open())}>
        <View>
          <If when={!!extra?.()}>
            <Text class={join("px-7 pb-1 text-muted-foreground", WORDS)}>{extra?.() ?? ""}</Text>
          </If>
          {rows(key, files, under)}
        </View>
      </If>
    </View>
  );
  const unlisted = () => v.picked()?.unlisted ?? v.unlisted();
  const sorted = () => (
    <View>
      <Text class="px-2 pb-1 text-body font-semibold text-foreground">{g().kinds.read.length > 0 ? `To read, ${num(g().kinds.read.length)}` : "Nothing needs reading here"}</Text>
      <Each of={g().folders} key={(f) => f.folder}>
        {(f) =>
          group(
            () => `${scope()}/${f().folder}`,
            () => f().folder || "Top folder",
            () => num(f().files.length),
            () => f().first === true || g().kinds.read.length <= 12,
            () => !f().first && f().folder !== "",
            () => f().files,
            undefined,
            () => (f().first ? "" : f().folder),
          )
        }
      </Each>
      <Each of={KINDS.filter(([kind]) => g().kinds[kind].length > 0)} key={([kind]) => kind}>
        {(kind) => (
          <View class={terminal ? undefined : "mt-2 border-t border-border pt-2"}>
            {group(
              () => `${scope()}/${kind()[0]}`,
              () => `${kind()[1]}, ${num(g().kinds[kind()[0]].length)}`,
              () => (kind()[0] === "same" ? swapWords(g()) : kind()[0] === "generated" ? "lock files" : ""),
              () => false,
              () => false,
              () => g().kinds[kind()[0]],
              () => (kind()[0] === "same" && g().risky > 0 ? `${num(g().risky)} ${g().risky === 1 ? "is a CI or package file" : "are CI or package files"}` : ""),
            )}
          </View>
        )}
      </Each>
    </View>
  );
  return (
    <View class="px-2 pb-4">
      <If when={!!query()}>
        <View>
          <Text testID="files-found" class="px-2 pb-1 text-body font-semibold text-foreground">{`${many(found().length, "file")} found`}</Text>
          {rows(() => `find:${query()}`, found)}
        </View>
      </If>
      <If when={!query() && g().count === 0}>
        <Text class={join("px-2 text-muted-foreground", WORDS)}>No files changed yet.</Text>
      </If>
      <If when={!query() && g().count > 0}>{sorted()}</If>
      <If when={!query() && unlisted() > 0}>
        <Text testID="files-unlisted" class={join("mx-2 mt-2 border-t border-border pt-2 text-muted-foreground", WORDS)}>{`And ${many(unlisted(), "more file")} that a command changed, not listed one by one.`}</Text>
      </If>
    </View>
  );
}

// ---- the panel's body -------------------------------------------------------------------------

/** The ids of the rows that show, top to bottom, for the arrow keys. */
function rowIds(v: WorkView): string[] {
  const out: string[] = [];
  if (v.tab() === "files") {
    const files = (key: string, list: Changed[]) => {
      out.push(...(v.isOpen(`more:${key}`) ? list : list.slice(0, PART)).map((file) => `file:${file.path}`));
      if (list.length > PART) out.push(`more:${key}`);
    };
    const query = v.find().trim().toLowerCase();
    const scope = v.picked()?.key ?? "all";
    if (v.picked()) out.push("only");
    if (query) {
      files(`find:${query}`, (v.picked()?.files ?? v.files()).filter((file) => file.path.toLowerCase().includes(query)));
      return out;
    }
    const g = v.listed();
    for (const f of g.folders) {
      out.push(`group:${scope}/${f.folder}`);
      if (v.isOpen(`${scope}/${f.folder}`, f.first === true || g.kinds.read.length <= 12)) files(`${scope}/${f.folder}`, f.files);
    }
    for (const [kind] of KINDS) {
      if (g.kinds[kind].length === 0) continue;
      out.push(`group:${scope}/${kind}`);
      if (v.isOpen(`${scope}/${kind}`)) files(`${scope}/${kind}`, g.kinds[kind]);
    }
    return out;
  }
  const step = (turn: WorkTurn, s: WorkStep) => {
    const id = v.idOf(turn, s);
    out.push(id);
    if (!v.stepOpen(turn, s)) return;
    out.push(`${id}:looked`);
    if (s.looked[0]) out.push(`${id}:all:${s.looked[0].id}`);
    out.push(`${id}:changed`, `${id}:ran-0`, `${id}:ran-1`, `${id}:ran`, ...s.ran.map((r) => `${id}:cmd:${r.command}`), `${id}:used`);
    if (s.used[0]) out.push(`${id}:all:${s.used[0].id}`);
    out.push(...s.helpers.map((_, i) => `${id}:helper-${i + 1}`), `${id}:thought`);
  };
  v.turns().forEach((turn, i, all) => {
    if (i < all.length - 1) {
      out.push(`turn:${turn.id}`);
      if (!v.isOpen(`turn:${turn.id}`)) return;
    }
    for (const s of turn.steps) step(turn, s);
  });
  return out;
}

/** Steps and files under their two tabs: the panel, and the page in its place. `foot` stands under them. */
export function WorkBody(props: { view: WorkView; agent: string; now: number; foot?: JSX.Element }) {
  const v = props.view;
  let input: Row | null = null;
  const search = () => {
    v.pickTab("files");
    setTimeout(() => input?.focus?.(), 0);
  };
  const keys = rowKeys(() => rowIds(v), search);
  v.onFocusRow((id) => keys.focus(id));
  const tab = (id: "steps" | "files", label: () => string) => (
    <BaseButton
      testID={`work-${id}`}
      role="tab"
      selected={v.tab() === id}
      accessibilityLabel={label()}
      onPress={() => v.pickTab(id)}
      class={join("h-7 justify-center rounded-sm px-3 text-row font-medium text-muted-foreground hover:bg-accent/60 selected:bg-accent selected:text-foreground max-wide:h-11 max-wide:px-4 max-wide:text-body", FOCUS)}
    >
      <Text>{label()}</Text>
    </BaseButton>
  );
  return (
    <View class="flex-1" onFocusIn={keys.focusIn} onFocusOut={keys.focusOut}>
      <If when={v.any()}>
        <View class="flex-row gap-1 px-3 pb-2 pt-3">
          {tab("steps", () => "Steps")}
          {tab("files", () => (v.files().length > 0 ? `Files ${num(v.files().length)}` : "Files"))}
        </View>
      </If>
      <If when={v.any() && v.tab() === "files" && v.files().length > 0}>
        <View class="gap-2 px-4 pb-2">
          <Input
            testID="files-find"
            ref={(r: unknown) => (input = r as Row | null)}
            value={v.find()}
            onChange={(e) => v.find.set(e.value)}
            placeholder="Find a file"
            accessibilityLabel="Find a file"
            autoCapitalize="none"
            class="h-8 rounded-sm bg-raised px-2.5 text-row text-foreground placeholder:text-muted-foreground max-wide:h-11 max-wide:text-input"
          />
          <If when={!!v.picked()}>
            <PressRow id="only" keys={keys} testID="files-only" label={`Only ${v.picked()?.label ?? ""}. Show all`} onPress={() => v.showAll()} class="bg-accent">
              <Text class={join("flex-1 text-foreground truncate", WORDS)}>{v.picked()?.label ?? ""}</Text>
              <Text class={join("shrink-0 text-muted-foreground", WORDS)}>Show all ×</Text>
            </PressRow>
          </If>
        </View>
      </If>
      <Scroll testID="work-list" class="flex-1">
        <If when={v.any() && v.tab() === "steps"}>
          <StepsList view={v} keys={keys} agent={props.agent} now={props.now} />
        </If>
        <If when={v.any() && v.tab() === "files"}>
          <FilesList view={v} keys={keys} />
        </If>
      </Scroll>
      {props.foot}
    </View>
  );
}

// ---- one file ---------------------------------------------------------------------------------

const LINES = 400;
const link = "text-link underline";

/** The change of one file. What every other file got too is hidden until it is asked for. */
export function FileView(props: { view: WorkView; /** Where Back goes. */ backTo: string }) {
  const v = props.view;
  const max = signal(LINES);
  const file = () => v.file();
  const kind = () => (file() ? (v.all().sorted.kinds.get(file()!.path) ?? "read") : "read");
  const swaps = () => v.all().sorted.swaps;
  /** Only what is this file's own: [lines, how many were left out]. */
  const own = (): [DiffLine[], number] => {
    const lines: DiffLine[] = [];
    let hidden = 0;
    for (const diff of file()?.diffs ?? [])
      for (const hunk of cachedHunks(diff)) {
        const left = withoutShared(hunk, swaps());
        hidden += Math.max(hunk.old.length, hunk.new.length) - (left ? Math.max(left.old.length, left.new.length) : 0);
        if (!left) continue;
        if (lines.length > 0) lines.push({ op: " ", text: "" });
        lines.push(...left.old.map((text) => ({ op: "-" as const, text })), ...left.new.map((text) => ({ op: "+" as const, text })));
      }
    return [lines, hidden];
  };
  const hidden = () => (kind() === "read" && swaps().length > 0 ? own()[1] : 0);
  const everything = () => v.whole() || kind() !== "read" || swaps().length === 0 || hidden() === 0;
  const lines = (): DiffLine[] => (everything() ? (file()?.diffs ?? []).flatMap((diff, i) => [...(i > 0 ? [{ op: " " as const, text: "" }] : []), ...diffLines(diff.oldText, diff.newText)]) : own()[0]);
  const said = () => {
    const f = file();
    if (!f) return "This file's change is no longer here.";
    if (f.unseen) return f.unseen === "new" ? "The agent made this file, but sent none of its lines." : "A command changed this file. The agent named it, but sent none of its lines.";
    if (deleted(f)) return `Deleted. Its ${many(countLines(f.diffs.at(-1)!).removed, "line")} are gone.`;
    if (kind() === "moved") return "Not a line of it changed.";
    if (kind() === "same") return `All it got is ${swapWords(v.all()) || "the change the others got"}.`;
    if (kind() === "generated") return "Written by a tool, not by hand.";
    return "";
  };
  /** The files beside it in the list it was opened from. */
  const near = () => (kind() === "read" ? v.listed().folders.flatMap((g) => g.files) : v.listed().kinds[kind()]);
  const at = () => near().findIndex((f) => f.path === v.path());
  const to = (by: number) => {
    const next = near()[at() + by];
    if (!next) return;
    max.set(LINES);
    v.openFile(next.path);
  };
  const touched = (): StepAt[] => (v.path() === null ? [] : v.touched(v.path()!));
  const mine = () => touched().filter((t) => t.turn.id === v.now().id);
  const before = () => touched().filter((t) => t.turn.id !== v.now().id);
  const why = () => [...touched()].reverse().find((t) => t.step.why);
  const small = (label: string, testID: string, run: () => void) => (
    <BaseButton testID={testID} onPress={run} hitSlop={8} class={join("rounded-sm max-wide:min-h-11 max-wide:justify-center", FOCUS)}>
      <Text class={join("text-row max-wide:text-body", link)}>{label}</Text>
    </BaseButton>
  );
  const pick = (label: string, testID: string, on: () => boolean, run: () => void) => (
    <BaseButton testID={testID} selected={on()} onPress={run} class={join("h-7 justify-center rounded-sm px-2.5 text-row font-medium text-muted-foreground hover:bg-accent/60 selected:bg-accent selected:text-foreground max-wide:h-11 max-wide:px-4", FOCUS)}>
      <Text>{label}</Text>
    </BaseButton>
  );
  return (
    <View testID="file-view" class="flex-1 bg-background">
      <View class="gap-1 border-b border-border px-4 py-2 wide:px-6">
        <View class="min-h-7 flex-row items-center gap-3">
          <BaseButton testID="file-back" accessibilityLabel={`Back to ${props.backTo.toLowerCase()}`} onPress={() => void v.back()} hitSlop={8} class={join("flex-row items-center gap-1 rounded-sm max-wide:min-h-11", FOCUS)}>
            <Icon name="back" tone="muted-foreground" />
            <Text class="text-row text-muted-foreground max-wide:text-body">{props.backTo}</Text>
          </BaseButton>
          <View class="flex-1" />
          <If when={at() > 0}>{small("Before", "file-before", () => to(-1))}</If>
          <If when={at() >= 0 && near().length > 1}>
            <Text class="text-row text-muted-foreground">{`${num(at() + 1)} of ${num(near().length)}`}</Text>
          </If>
          <If when={at() >= 0 && at() < near().length - 1}>{small("Next", "file-next", () => to(1))}</If>
        </View>
        <View class="flex-row items-start gap-3">
          <Text testID="file-path" role="header" class="flex-1 font-mono text-row font-semibold leading-[1.45] text-foreground">{v.path() ?? ""}</Text>
          <Counts added={file()?.added ?? 0} removed={file()?.removed ?? 0} />
        </View>
        <If when={!!file()?.from}>
          <Text testID="file-from" class="text-row text-muted-foreground">
            {"Moved from "}
            <Text class="font-mono text-meta">{file()?.from ?? ""}</Text>
          </Text>
        </If>
        <If when={touched().length > 0}>
          <View class="flex-row flex-wrap items-center gap-x-1.5">
            <Text class="text-row text-muted-foreground">{mine().length === 0 ? "Changed after" : mine().length === 1 ? "Changed in step" : "Changed in steps"}</Text>
            <Each of={mine()} key={(t) => t.step.id}>
              {(t) => small(String(t().n), `file-step-${t().n}`, () => v.showStep(t().turn, t().step))}
            </Each>
            <If when={mine().length > 0 && before().length > 0}>
              <Text class="text-row text-muted-foreground">and after</Text>
            </If>
            <Each of={before().filter((t, i, all) => all.findIndex((o) => o.turn.id === t.turn.id) === i)} key={(t) => t.turn.id}>
              {(t) => small(`"${clip(t().turn.words || "the start", 40)}"`, `file-turn-${t().turn.id}`, () => v.showStep(t().turn, t().step))}
            </Each>
          </View>
        </If>
      </View>
      <Scroll testID="file-lines" class="flex-1">
        <If when={hidden() > 0}>
          <View class="flex-row flex-wrap items-center gap-1 px-4 pt-2 wide:px-6">
            {pick("Only what differs", "file-own", () => !v.whole(), () => v.whole.set(false))}
            {pick("Everything", "file-whole", () => v.whole(), () => v.whole.set(true))}
          </View>
        </If>
        <If when={hidden() > 0 && !v.whole()}>
          <Text testID="file-hidden" class="px-4 pt-2 text-row text-muted-foreground wide:px-6">{`${many(hidden(), "line")} with only ${swapWords(v.all())} ${hidden() === 1 ? "is" : "are"} hidden.`}</Text>
        </If>
        <If when={!!said()}>
          <Text class="px-4 pt-2 text-row text-muted-foreground wide:px-6">{said()}</Text>
        </If>
        <View class="py-2">
          <Each of={lines().slice(0, max())}>
            {(line) => (
              <View class={join("flex-row px-4 wide:px-6", line().op === "+" ? "bg-diff-add" : line().op === "-" ? "bg-diff-del" : undefined)}>
                <Text class={join("w-4 shrink-0 font-mono text-row leading-[1.5]", line().op === "+" ? "text-done" : "text-destructive")}>{line().op === " " ? "" : line().op === "-" ? "−" : "+"}</Text>
                <Text class={join("flex-1 font-mono text-row leading-[1.5]", line().op === " " ? "text-muted-foreground" : "text-foreground")}>{line().text || " "}</Text>
              </View>
            )}
          </Each>
          <If when={lines().length > max()}>
            <View class="items-start px-4 pt-2 wide:px-6">{small(`Show ${num(Math.min(LINES, lines().length - max()))} more lines`, "file-more", () => max.set(max() + LINES))}</View>
          </If>
        </View>
        <If when={!!why()}>
          <View class="mt-2 gap-0.5 border-t border-border px-4 py-3 wide:px-6">
            <Text class="text-meta text-muted-foreground">{`Why, in "${why()?.step.name ?? ""}"`}</Text>
            <Text class="text-body leading-[1.5] text-foreground">{why()?.step.why ?? ""}</Text>
          </View>
        </If>
      </Scroll>
    </View>
  );
}

// ---- where there is no panel ------------------------------------------------------------------

/** Over the message box: the step it is at, and the way to all of them. */
export function WorkLine(props: { view: WorkView }) {
  const v = props.view;
  const at = () => v.now().steps.find((step) => step.state === "working") ?? v.now().steps.find((step) => step.state === "failed" || step.state === "stopped");
  const state = (): StepState => at()?.state ?? "done";
  const name = () => at()?.name ?? `${many(v.now().steps.length, "step")}, all done`;
  const files = () => v.files().length;
  const under = () =>
    [
      at() ? (state() === "working" ? whereLine(v.now().steps) : `${MARK[state()].words} at step ${v.now().steps.indexOf(at()!) + 1} of ${v.now().steps.length}`) : "",
      files() > 0 ? `${many(files(), "file")}${state() === "working" ? " so far" : `, ${num(v.all().kinds.read.length)} to read`}` : "",
    ]
      .filter(Boolean)
      .join(", ");
  return (
    <If when={v.any()}>
      <BaseButton
        testID="work-line"
        accessibilityLabel={`What it did: ${name()}. ${under()}`}
        onPress={() => v.openPage()}
        class={join("flex-row items-center gap-2 rounded-md bg-card px-3 hover:bg-accent/60 active:bg-accent", terminal ? "" : "min-h-11 py-1.5", FOCUS)}
      >
        <StepMark state={state()} />
        <View class="flex-1">
          <Text class="text-body font-medium text-foreground truncate">{name()}</Text>
          <If when={!!under()}>
            <Text class="text-row text-muted-foreground truncate">{under()}</Text>
          </If>
        </View>
        <Chevron />
      </BaseButton>
    </If>
  );
}

/** The panel's body as a page of its own, or the file opened from it. */
export function WorkPage(props: { view: WorkView; agent: string; now: number; /** How the task stands. */ standing: string; /** It waits for an answer, given in the conversation. */ waiting: boolean; foot?: JSX.Element }) {
  const v = props.view;
  return (
    <View testID="work-page" class="flex-1 bg-background" style={{ paddingBottom: isWide() ? 0 : safeArea().bottom }}>
      <View class={join("flex-1", v.path() !== null && "invisible")}>
        <View class="min-h-14 flex-row items-center gap-2 border-b border-border px-4 py-2 wide:px-6">
          <IconButton testID="work-back" icon="back" label="Back to the conversation" onPress={() => v.close()} large class="-ml-3" />
          <View class="flex-1">
            <Text role="header" class="text-input font-semibold leading-[1.2] text-foreground">What it did</Text>
            <Text class="text-meta text-muted-foreground">{v.running() && v.now().steps.length > 0 ? whereLine(v.now().steps) : props.standing}</Text>
          </View>
        </View>
        <If when={props.waiting}>
          <BaseButton testID="work-waiting" onPress={() => v.close()} class={join("min-h-11 flex-row items-center gap-2 border-l-4 border-attention bg-raised px-3", FOCUS)}>
            <Text class="flex-1 text-body text-attention">{`${props.agent} waits for your answer`}</Text>
            <Chevron />
          </BaseButton>
        </If>
        <WorkBody view={v} agent={props.agent} now={props.now} foot={props.foot} />
      </View>
      <If when={v.path() !== null}>
        <View class="absolute inset-0">
          <FileView view={v} backTo="What it did" />
        </View>
      </If>
    </View>
  );
}

// ---- in the conversation ----------------------------------------------------------------------

/** A finished step, as one line that opens it. */
export function StepDone(props: { view: WorkView; at: StepAt }) {
  const step = () => props.at.step;
  /** The agent's own sentence stands right above it, so the line says what was done. */
  const name = () => (step().from === "plan" ? step().name : step().did);
  const files = () => (step().from === "plan" && step().changed.length > 0 ? many(step().changed.length, "file") : "");
  return (
    <BaseButton
      testID={`done-step-${props.at.n}`}
      accessibilityLabel={`${name()}: ${MARK[step().state].words.toLowerCase()}${files() ? `, ${files()}` : ""}. See the step`}
      onPress={() => props.view.showStep(props.at.turn, step())}
      hitSlop={6}
      class={join("flex-row items-center gap-2 rounded-sm hover:bg-accent/60", terminal ? "" : "min-h-7 max-wide:min-h-11", FOCUS)}
    >
      <StepMark state={step().state} />
      <Text class="-ml-1 flex-1 text-body leading-[1.5] text-muted-foreground">{name()}</Text>
      <If when={notFixed(step()) > 0}>
        <Text class="shrink-0 text-row text-destructive">{`${notFixed(step())} failed`}</Text>
      </If>
      <If when={!!files()}>
        <Text class="shrink-0 text-row text-muted-foreground">{files()}</Text>
      </If>
      <Chevron />
    </BaseButton>
  );
}

/** What an answer changed, in one line however many files it was. */
export function ChangedLine(props: { view: WorkView; turn: string; files: Changed[] }) {
  const files = () => props.view.named(props.files);
  const groups = () => props.view.groupsOf(`answer:${props.turn}`, files());
  const single = () => (files().length === 1 ? files()[0]! : null);
  const press = () => (single() ? props.view.openFile(single()!.path) : props.view.showFiles(props.view.turns().length > 1 ? { turn: props.turn } : null));
  return (
    <BaseButton
      testID={`changed-files-${props.turn}`}
      accessibilityLabel={single() ? `Changed ${single()!.path}. See the change` : `${many(files().length, "file")} changed, ${groups().kinds.read.length} to read. See the files`}
      onPress={press}
      hitSlop={6}
      class={join("flex-row items-center gap-2 rounded-sm hover:bg-accent/60", terminal ? "" : "min-h-7 max-wide:min-h-11", FOCUS)}
    >
      <Text class="flex-1 text-body leading-[1.5] text-foreground">
        {single() ? "Changed " : `${many(files().length, "file")} changed`}
        <Text class={single() ? "font-mono text-row" : "text-muted-foreground"}>{single() ? single()!.path : `, ${num(groups().kinds.read.length)} to read`}</Text>
      </Text>
      <Counts added={groups().added} removed={groups().removed} />
      <Chevron />
    </BaseButton>
  );
}
