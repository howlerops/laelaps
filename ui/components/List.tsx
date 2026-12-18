// Rows (standard §5, §6): the sidebar's dense rows (32 px) on wide screens, and the phone's grouped
// lists (44 px rows, hairlines inset 16 px). A row shows the fields its layout names, so a person's
// layout file can reorder or drop them (§11).

import type { JSX } from "nsh";
import { Text, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import type { RowField } from "../config/defaults";
import type { Status } from "../status";
import { Icon, type IconName } from "./Button";
import { LetterTile, Pill, StatusDot } from "./Status";
import { SectionLabel } from "./Type";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");
const FOCUS = "focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring";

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

/** The sidebar: the `panel` surface, a hairline on its right, scrolling content and a fixed footer. */
export function Sidebar(props: { header?: JSX.Element; children?: JSX.Element; footer?: JSX.Element; testID?: string }) {
  return (
    <View testID={props.testID} class="flex-1 bg-sidebar text-sidebar-foreground">
      {props.header}
      <View class="flex-1">{props.children}</View>
      {props.footer}
    </View>
  );
}

/** A labelled group of rows; `tile` makes the header a machine's (letter tile, name, dot, `+`). */
export function SidebarSection(props: {
  label: string;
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
}) {
  return (
    <View testID={props.testID} class="gap-px pb-3">
      <View accessibilityLabel={props.accessibilityLabel} class="h-8 flex-row items-center gap-2 px-3">
        <If when={props.tile}>
          <LetterTile name={props.tile!} dim={props.dim} />
        </If>
        {props.tile ? (
          <Text class={join("flex-1 text-row font-medium", props.dim ? "text-muted-foreground" : "text-foreground")}>
            {props.label}
          </Text>
        ) : (
          <SectionLabel class="flex-1">{props.label}</SectionLabel>
        )}
        <If when={props.status}>
          <StatusDot testID={props.statusTestID} status={props.status!} label={props.statusLabel} />
        </If>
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
}) {
  return (
    <BaseButton
      testID={props.testID}
      selected={props.selected}
      accessibilityLabel={props.accessibilityLabel}
      onPress={props.onPress}
      class={join("mx-2 min-h-8 flex-row items-center gap-2 rounded-md px-2 py-1 hover:bg-accent/60 active:bg-accent selected:bg-sidebar-accent", FOCUS)}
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
    </BaseButton>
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

/** A labelled group of 44 px rows on a `panel` card (radius 12). */
export function ListGroup(props: { label?: string; count?: number; attention?: boolean; testID?: string; footer?: JSX.Element; children?: JSX.Element }) {
  return (
    <View testID={props.testID} class="gap-2">
      <If when={props.label}>
        <View class="flex-row items-center gap-2 px-4">
          <SectionLabel class={props.attention ? "text-attention" : undefined}>{props.label}</SectionLabel>
          <If when={props.count !== undefined}>
            <Text class={join("text-label font-medium", props.attention ? "text-attention" : "text-muted-foreground")}>{String(props.count)}</Text>
          </If>
        </View>
      </If>
      <View class="overflow-hidden rounded-lg bg-card">{props.children}</View>
      {props.footer}
    </View>
  );
}

/** A 44 px row: dot or tile, title over a muted status line, age right-aligned, then a chevron.
 * Rows after the first have a hairline inset 16 px. */
export function ListRow(props: {
  row: RowData;
  fields: RowField[];
  testID?: string;
  accessibilityLabel?: string;
  dim?: boolean;
  chevron?: boolean;
  onPress?: () => void;
  children?: JSX.Element;
}) {
  const subtitle = () =>
    [props.fields.includes("subtitle") ? props.row.subtitle : "", props.fields.includes("machine") ? props.row.machine : ""]
      .filter(Boolean)
      .join(" · ");
  return (
    <View class="ml-4 border-t border-border first:border-t-0">
      <BaseButton
        testID={props.testID}
        accessibilityLabel={props.accessibilityLabel}
        onPress={props.onPress}
        class={join("-ml-4 min-h-11 flex-row items-center gap-3 px-4 py-2 active:bg-accent", props.dim && "opacity-60", FOCUS)}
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
        <If when={props.chevron !== false}>
          <Icon name="chevron" tone="subtle" />
        </If>
      </BaseButton>
      {props.children}
    </View>
  );
}
