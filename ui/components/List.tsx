// Rows (standard §5, §6): the sidebar's dense rows (32 px) on wide screens, and the phone's grouped
// lists (44 px rows, hairlines inset 16 px). A row shows the fields its layout names, so a person's
// layout file can reorder or drop them (§11).

import type { JSX } from "nsh";
import { keymap, Scroll, Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import type { ActionId } from "../actionList";
import { offered } from "../actions";
import type { RowField } from "../config/defaults";
import type { Status } from "../status";
import { Icon, type IconName } from "./Button";
import { LetterTile, Pill, StatusDot } from "./Status";
import { SectionLabel } from "./Type";
import { settings } from "../config/ui";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";
/** `density: comfortable` (§11 settings) gives rows more air: 40 px in the sidebar, 56 on phones. */
const roomy = () => settings().density === "comfortable";

/** What a row can show; `fields` picks and orders them. */
export type RowData = {
  title: string;
  subtitle?: string;
  machine?: string;
  age?: string;
  status?: Status;
  statusLabel?: string;
  pill?: string | null;
  tile?: string;
  /** Finds the row's status dot in tests. */
  statusTestID?: string;
};

/** Whether `field` shows, and on which side of the title. */
const side = (fields: RowField[], field: RowField): "before" | "after" | null => {
  const at = fields.indexOf(field);
  if (at < 0) return null;
  return at < fields.indexOf("title") ? "before" : "after";
};

/** The marks on one side of a row's title, in the layout's order. */
function Marks(props: { row: RowData; fields: RowField[]; size: "sm" | "lg"; where: "before" | "after" }) {
  const here = (field: RowField) => side(props.fields, field) === props.where;
  return (
    <>
      <If when={here("tile") && props.row.tile}>
        <LetterTile name={props.row.tile!} size={props.size} />
      </If>
      <If when={here("pill") && props.row.pill}>
        <Pill label={props.row.pill!} />
      </If>
      <If when={here("age") && props.row.age}>
        <Text class="text-meta text-muted-foreground">{props.row.age}</Text>
      </If>
      <If when={here("status") && props.row.status}>
        <StatusDot testID={props.row.statusTestID} status={props.row.status!} label={props.row.statusLabel} />
      </If>
    </>
  );
}

// ---- sidebar ----------------------------------------------------------------------------------

// ---- keyboard: Up / Down between rows ------------------------------------------------------------
// The rows are Buttons (each needs its own test id, which nsh/base Tree's rows do not take), so the
// arrows are the sidebar's own: while the focus is inside it, Up and Down move the focus to the row
// before or after (Home / End to the first and last), and Return opens the focused row as any
// focused button's press does.

type Focusable = { focus?: () => void };

export type ListNav = {
  ref: (id: string) => (r: unknown) => void;
  focused: (id: string) => () => void;
  focusIn: () => void;
  focusOut: () => void;
};

/** Arrow-key navigation over rows in `order` (row ids, top to bottom). */
export function listNav(order: () => string[]): ListNav {
  const refs = new Map<string, Focusable>();
  let current: string | null = null;
  let unbind: (() => void) | null = null;
  const go = (pick: (ids: string[], at: number) => string | undefined) => {
    const ids = order().filter((id) => refs.has(id));
    const next = pick(ids, current ? ids.indexOf(current) : -1);
    if (!next) return;
    try {
      refs.get(next)?.focus?.();
      current = next;
    } catch {
      refs.delete(next);
    }
  };
  return {
    ref: (id) => (r) => {
      if (r) refs.set(id, r as Focusable);
      else refs.delete(id);
    },
    focused: (id) => () => {
      current = id;
    },
    focusIn: () => {
      unbind?.();
      unbind = keymap.bind(
        {
          down: () => go((ids, at) => ids[Math.min(ids.length - 1, at + 1)]),
          up: () => go((ids, at) => ids[Math.max(0, at - 1)]),
          home: () => go((ids) => ids[0]),
          end: () => go((ids) => ids.at(-1)),
        },
        { repeat: true, when: "notEditing" },
      );
    },
    focusOut: () => {
      unbind?.();
      unbind = null;
    },
  };
}

/** The sidebar: the `panel` surface, a hairline on its right, scrolling content and a fixed footer.
 * With `nav`, Up and Down move between its rows while the focus is inside it. */
export function Sidebar(props: { header?: JSX.Element; children?: JSX.Element; footer?: JSX.Element; testID?: string; nav?: ListNav }) {
  return (
    <View testID={props.testID} class="flex-1 bg-sidebar text-sidebar-foreground" onFocusIn={props.nav?.focusIn} onFocusOut={props.nav?.focusOut}>
      {props.header}
      <Scroll class="flex-1">{props.children}</Scroll>
      {props.footer}
    </View>
  );
}

/** A labelled group of rows; `tile` makes the header a machine's (letter tile, name, dot), and
 * `onPress` makes that header a row of its own that opens the machine. */
export function SidebarSection(props: {
  label: string;
  /** What waits for the person: a gold label. */
  attention?: boolean;
  testID?: string;
  accessibilityLabel?: string;
  tile?: string;
  /** Finds the header's status dot in tests. */
  statusTestID?: string;
  status?: Status;
  statusLabel?: string;
  dim?: boolean;
  trailing?: JSX.Element;
  children?: JSX.Element;
  onPress?: () => void;
  headerTestID?: string;
  selected?: boolean;
  nav?: ListNav;
  navId?: string;
}) {
  const inner = () => (
    <>
      <If when={props.tile}>
        <LetterTile name={props.tile!} dim={props.dim} />
      </If>
      {props.tile ? (
        <Text class={join("flex-1 text-row font-medium truncate", props.dim ? "text-muted-foreground" : "text-foreground")}>{props.label}</Text>
      ) : (
        <SectionLabel class={props.attention ? "flex-1 text-attention" : "flex-1"}>{props.label}</SectionLabel>
      )}
      <If when={props.status}>
        <StatusDot testID={props.statusTestID} status={props.status!} label={props.statusLabel} />
      </If>
    </>
  );
  return (
    <View testID={props.testID} class="gap-px pb-3">
      <View class="h-8 flex-row items-center gap-1 pr-3" onFocusIn={props.nav && props.navId ? props.nav.focused(props.navId) : undefined}>
        {props.onPress ? (
          <BaseButton
            testID={props.headerTestID}
            ref={props.nav && props.navId ? props.nav.ref(props.navId) : undefined}
            selected={props.selected}
            accessibilityLabel={props.accessibilityLabel ?? props.label}
            onPress={props.onPress}
            class={join("ml-2 h-8 flex-1 flex-row items-center gap-2 rounded-md px-1 hover:bg-accent/60 active:bg-accent selected:bg-sidebar-accent", FOCUS)}
          >
            {inner()}
          </BaseButton>
        ) : (
          <View accessibilityLabel={props.accessibilityLabel} class="h-8 flex-1 flex-row items-center gap-2 pl-4">
            {inner()}
          </View>
        )}
        {props.trailing}
      </View>
      {props.children}
    </View>
  );
}

/** One dense row: dot, title, muted subtitle under it, trailing pill and age; selected = `raised`. */
export function SidebarRow(props: {
  row: RowData;
  fields: RowField[];
  selected?: boolean;
  testID?: string;
  accessibilityLabel?: string;
  onPress?: () => void;
  nav?: ListNav;
  navId?: string;
  /** After the row's own marks: what mods add (`sidebar.row.trailing`, UX-005). */
  trailing?: JSX.Element;
  /** It waits for the person: a soft band with the gold bar. */
  you?: boolean;
}) {
  return (
    <View onFocusIn={props.nav && props.navId ? props.nav.focused(props.navId) : undefined}>
    <BaseButton
      testID={props.testID}
      ref={props.nav && props.navId ? props.nav.ref(props.navId) : undefined}
      selected={props.selected}
      accessibilityLabel={props.accessibilityLabel}
      onPress={props.onPress}
      class={join("flex-row items-center gap-2 pr-4 hover:bg-accent/60 active:bg-accent selected:bg-sidebar-accent", props.you ? "border-l-4 border-attention bg-raised pl-3" : "pl-4", roomy() ? "min-h-10 py-2" : "min-h-8 py-1", FOCUS)}
    >
      <Marks row={props.row} fields={props.fields} size="sm" where="before" />
      <View class="flex-1 gap-px">
        <Text class="text-row font-medium text-foreground truncate">
          {props.row.title}
        </Text>
        <If when={props.fields.includes("subtitle") && props.row.subtitle}>
          <Text class="text-meta text-muted-foreground truncate">
            {props.row.subtitle}
          </Text>
        </If>
      </View>
      <Marks row={props.row} fields={props.fields} size="sm" where="after" />
      {props.trailing}
    </BaseButton>
    </View>
  );
}

/** A quiet action row at the end of a sidebar section ("Add a computer"). */
export function SidebarAction(props: { label: string; icon: IconName; testID?: string; onPress?: () => void }) {
  return (
    <BaseButton
      testID={props.testID}
      onPress={props.onPress}
      class={join("mx-2 h-8 flex-row items-center gap-2 rounded-md px-2 text-muted-foreground hover:bg-accent/60 active:bg-accent", FOCUS)}
    >
      <Icon name={props.icon} tone="muted-foreground" />
      <Text class="text-row text-muted-foreground truncate">{props.label}</Text>
    </BaseButton>
  );
}

// ---- phone lists ------------------------------------------------------------------------------

/** A labelled group of 44 px rows on a soft `card` (radius 8), or `flat` on the page itself. */
export function ListGroup(props: { label?: string; count?: number; attention?: boolean; flat?: boolean; testID?: string; footer?: JSX.Element; children?: JSX.Element }) {
  return (
    <View testID={props.testID} class={props.flat ? "gap-1" : "gap-2"}>
      <If when={props.label}>
        <View class={join("flex-row items-center gap-2", !props.flat && "px-4")}>
          <SectionLabel class={props.attention ? "text-attention" : undefined}>{props.label}</SectionLabel>
          <If when={props.count !== undefined}>
            <Text class={join("text-label font-medium", props.attention ? "text-attention" : "text-muted-foreground")}>{String(props.count)}</Text>
          </If>
        </View>
      </If>
      <View class={props.flat ? undefined : "overflow-hidden rounded-lg bg-card"}>{props.children}</View>
      {props.footer}
    </View>
  );
}

/** A 44 px row: dot or tile, title over a muted status line, age right-aligned, then a chevron.
 * Rows after the first have a hairline inset 16 px. `task` draws it on the page itself, with no line and no
 * chevron; `you` is the row that waits for the person: a soft band with the gold bar. */
export function ListRow(props: {
  /** What pressing it does, from ui/actionList.ts. */
  action?: ActionId;
  row: RowData;
  fields: RowField[];
  testID?: string;
  accessibilityLabel?: string;
  dim?: boolean;
  chevron?: boolean;
  task?: boolean;
  you?: boolean;
  onPress?: () => void;
  children?: JSX.Element;
}) {
  offered({ action: props.action, about: props.row.title, onPress: () => props.onPress?.() });
  const subtitle = () =>
    [props.fields.includes("subtitle") ? props.row.subtitle : "", props.fields.includes("machine") ? props.row.machine : ""]
      .filter(Boolean)
      .join(" · ");
  return (
    <View class={props.task ? undefined : "ml-4 border-t border-border first:border-t-0"}>
      <BaseButton
        testID={props.testID}
        accessibilityLabel={props.accessibilityLabel}
        onPress={props.onPress}
        class={join("flex-row items-center gap-3 active:bg-accent", props.task ? "-mx-4 pr-4" : "-ml-4 px-4", props.task && (props.you ? "border-l-4 border-attention bg-raised pl-3" : "pl-4"), roomy() ? "min-h-14 py-3" : "min-h-11 py-2", props.dim && "opacity-60", FOCUS)}
      >
        <Marks row={props.row} fields={props.fields} size="lg" where="before" />
        <View class="flex-1 gap-0.5">
          <Text class="text-input font-medium text-foreground truncate">
            {props.row.title}
          </Text>
          <If when={subtitle()}>
            <Text class="text-row text-muted-foreground truncate">
              {subtitle()}
            </Text>
          </If>
        </View>
        <Marks row={props.row} fields={props.fields} size="sm" where="after" />
        <If when={props.chevron ?? !props.task}>
          <Icon name="chevron" tone="subtle" />
        </If>
      </BaseButton>
      {props.children}
    </View>
  );
}
