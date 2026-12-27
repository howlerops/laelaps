// Buttons (standard §6): 8 px corners. `primary` is ink on light and paper on dark; gold is never a
// button colour (§2.2). Icons are template images tinted by token, and a glyph in
// a terminal.

import type { JSX } from "nsh";
import { Canvas, Image, platform, Text, View } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import { offered } from "../actions";
import type { ActionId } from "../actionList";
import attach from "../icons/attach.svg";
import back from "../icons/back.svg";
import chevron from "../icons/chevron.svg";
import chevronDown from "../icons/chevron-down.svg";
import close from "../icons/close.svg";
import expand from "../icons/expand.svg";
import image from "../icons/image.svg";
import mark8 from "../icons/laelaps-8.svg";
import mark16 from "../icons/laelaps-16.svg";
import MARK from "../icons/laelaps-mark.json";
import more from "../icons/more.svg";
import plus from "../icons/plus.svg";
import search from "../icons/search.svg";
import settingsIcon from "../icons/settings.svg";
import sidebar from "../icons/sidebar.svg";

const ICONS = {
  attach,
  back,
  chevron,
  "chevron-down": chevronDown,
  close,
  expand,
  image,
  more,
  plus,
  search,
  settings: settingsIcon,
  sidebar,
} as const;
const GLYPHS: Record<IconName, string> = {
  attach: "+",
  back: "‹",
  chevron: "›",
  "chevron-down": "▾",
  close: "×",
  expand: "⤢",
  image: "▣",
  more: "⋯",
  plus: "+",
  search: "⌕",
  settings: "⚙",
  sidebar: "◧",
};
export type IconName = keyof typeof ICONS;

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

/** A 16 px icon in the text colour around it (`tone` names a colour token's tint class). */
export function Icon(props: { name: IconName; class?: string; tone?: string }) {
  if (platform.idiom === "terminal") return <Text class={props.tone ? `text-${props.tone}` : undefined}>{GLYPHS[props.name]}</Text>;
  return <Image src={ICONS[props.name]} class={join("size-4", `tint-${props.tone ?? "foreground"}`, props.class)} />;
}

export type Variant = "primary" | "secondary" | "ghost" | "destructive";
export type Size = "sm" | "md" | "lg";

const VARIANT: Record<Variant, string> = {
  primary: "bg-primary text-primary-foreground hover:bg-primary/90 active:bg-primary/80",
  secondary: "bg-raised text-foreground hover:bg-accent active:bg-accent",
  ghost: "text-foreground hover:bg-accent active:bg-accent",
  destructive: "bg-destructive text-primary-foreground hover:bg-destructive/90 active:bg-destructive/80",
};
const SIZE: Record<Size, string> = {
  sm: "h-7 px-3 text-meta",
  md: "h-9 px-4 text-body",
  lg: "h-11 px-5 text-body",
};
const FOCUS_ROW = "focus-visible:outline-2 focus-visible:outline-ring";
const FOCUS = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring";

export type ButtonProps = {
  /** What it does, from the shared list (ui/actionList.ts): the palette and its keys then do it too. */
  action?: ActionId;
  /** Which thing it does it to, where the page has several. */
  about?: string;
  label?: string;
  children?: JSX.Element;
  variant?: Variant;
  size?: Size;
  icon?: IconName;
  /** Full width: only inside phone sheets and the sign-in card (standard §6). */
  block?: boolean;
  selected?: boolean;
  disabled?: boolean;
  busy?: boolean;
  testID?: string;
  accessibilityLabel?: string;
  /** A muted key hint after the label ("A", "⌘↵"), desktops only. */
  hint?: string;
  class?: string;
  onPress?: () => void;
};

export function Button(props: ButtonProps) {
  offered(props);
  const variant = () => props.variant ?? "secondary";
  const onInk = () => variant() === "primary" || variant() === "destructive";
  return (
    <BaseButton
      testID={props.testID}
      disabled={props.disabled}
      busy={props.busy}
      selected={props.selected}
      accessibilityLabel={props.accessibilityLabel}
      onPress={props.onPress}
      class={join(
        "flex-row items-center justify-center gap-2 rounded-md font-medium transition-colors disabled:opacity-40",
        FOCUS,
        VARIANT[variant()],
        SIZE[props.size ?? "md"],
        props.block && "self-stretch",
        props.class,
      )}
    >
      <If when={props.icon}>
        <Icon name={props.icon!} tone={onInk() ? "primary-foreground" : "foreground"} />
      </If>
      <If when={props.label}>
        <Text>{props.label}</Text>
      </If>
      <If when={props.hint && platform.desktop}>
        <Text class={join("font-mono text-label", onInk() ? "text-primary-foreground/60" : "text-muted-foreground")}>{props.hint}</Text>
      </If>
      {props.children}
    </BaseButton>
  );
}

/** A row or a box that is one button: it draws itself, and offers its action like a `Button`. */
export function RowButton(props: { action: ActionId; about?: string; testID?: string; accessibilityLabel?: string; disabled?: boolean; class?: string; onPress: () => void; children: JSX.Element }) {
  offered(props);
  return (
    <BaseButton testID={props.testID} disabled={props.disabled} accessibilityLabel={props.accessibilityLabel} onPress={props.onPress} class={join(FOCUS_ROW, props.class)}>
      {props.children}
    </BaseButton>
  );
}

/** An action whose button is not on the screen by itself: an entry of a menu that opens. */
export function Offer(props: { action: ActionId; about?: string; run: () => void }) {
  offered({ action: props.action, about: props.about, onPress: () => props.run() });
  return null;
}

/** A 28 px square ghost button with one icon (44 px round with `large`); its label is the tooltip on
 * desktops and what screen readers say. */
export function IconButton(props: {
  action?: ActionId;
  about?: string;
  icon: IconName;
  label: string;
  testID?: string;
  onPress?: () => void;
  disabled?: boolean;
  class?: string;
  large?: boolean;
}) {
  offered(props);
  return (
    <BaseButton
      testID={props.testID}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      hitSlop={props.large ? 0 : 8}
      class={join(
        props.large ? "size-11 rounded-md" : "size-7 rounded-sm",
        "items-center justify-center text-muted-foreground hover:bg-accent active:bg-accent disabled:opacity-40",
        FOCUS,
        props.class,
      )}
      tooltip={
        platform.desktop ? (
          <Tooltip placement="bottom" class="rounded-sm border border-border bg-popover px-2 py-1 shadow-lg">
            <Text class="text-meta text-popover-foreground">{props.label}</Text>
          </Tooltip>
        ) : undefined
      }
    >
      <Icon name={props.icon} tone="muted-foreground" />
    </BaseButton>
  );
}

/** The app mark (standard §5, §7): Laelaps, a sitting wolfhound, drawn from
 * icons/laelaps-mark.json (`gen-mark.py` writes the SVGs). Untinted and on no tile: its own dark
 * outline carries it. An art pixel is always a whole number of screen pixels, so it stays crisp:
 * the 16 × 16 at 1x in a 20 px box in the sidebar's header ("sm"), at 2x (32 px) on the sign-in
 * card ("lg"), at 4x (64 px) on welcome and empty screens ("xl"), and the 8 × 8 at 1x in a 12 px box wherever the mark is 12 px or less ("xs").
 * Decorative: "Laelaps" is written beside or under it, so screen readers skip it (a11y.md). In a
 * terminal, the 6 × 2 badge. */
export function AppMark(props: { size?: "xs" | "sm" | "lg" | "xl" }) {
  if (platform.idiom === "terminal") return <TerminalBadge />;
  const size = props.size ?? "sm";
  const box = size === "xl" ? "size-16" : size === "lg" ? "size-8" : size === "xs" ? "size-3" : "size-5";
  const art = size === "xl" ? "size-16" : size === "lg" ? "size-8" : size === "xs" ? "size-2" : "size-4";
  return (
    <View testID="app-mark" accessibilityElementsHidden class={join("items-center justify-center", box)}>
      <Image src={size === "xs" ? mark8 : mark16} class={art} />
    </View>
  );
}

/** Whether the terminal shows colours: not under `NO_COLOR` (no-color.org) or nsh's
 * `NSH_TUI_COLORS=mono`, where the badge would lose its picture. */
function terminalColours(): boolean {
  try {
    if ((process.env.NO_COLOR ?? "") !== "") return false;
    return !["mono", "none"].includes((process.env.NSH_TUI_COLORS ?? "").toLowerCase());
  } catch {
    return true;
  }
}

/** The terminal's mark: the 6 × 2 badge as one row of 6 Cells, each `▀` with the top pixel as its
 * foreground and the bottom one as its background. A canvas, because nsh's terminal painter maps
 * app colours onto the terminal's 16 theme colours but keeps a drawing's own (true colour where
 * `COLORTERM` says so, else the nearest xterm-256 entry), and paints an opaque fill over half a
 * Cell as a half block. A Cell is 8 × 16 points, so each pixel is an 8 × 8 fill. The box (6 × 1
 * Cells) is the View's and the canvas only fills it (`h-full w-full`): the terminal leaves out a
 * canvas whose own size is 48 points or less both ways, taking it for an icon. Under `NO_COLOR`
 * the plain "L". */
function TerminalBadge() {
  if (!terminalColours()) return <Text class="font-semibold text-foreground">L</Text>;
  const rows = MARK.badge;
  const palette: Record<string, string> = MARK.palette;
  return (
    <View testID="app-mark" accessibilityElementsHidden class="h-4 w-12">
      <Canvas
        class="h-full w-full"
        draw={(cx, size) => {
          const w = size.width / rows[0].length;
          const h = size.height / rows.length;
          rows.forEach((row, y) =>
            [...row].forEach((letter, x) => {
              const colour = palette[letter];
              if (!colour) return;
              cx.fillStyle = colour;
              cx.fillRect(x * w, y * h, w, h);
            }),
          );
        }}
      />
    </View>
  );
}

/** The hound's strip: the 6 x 2 badge, 6 px to an art pixel, on a page's bottom line where Teumi has
 * its own. Decorative; in a terminal, the same badge as one row of Cells. */
export function MarkStrip() {
  if (platform.idiom === "terminal") return <TerminalBadge />;
  const palette: Record<string, string> = MARK.palette;
  return (
    <View accessibilityElementsHidden class="shrink-0">
      {MARK.badge.map((row) => (
        <View class="flex-row">
          {[...row].map((letter) => (
            <View class="size-1.5" style={{ backgroundColor: palette[letter] ?? "transparent" }} />
          ))}
        </View>
      ))}
    </View>
  );
}

/** A row of buttons, gap 8. */
export function ButtonRow(props: { children?: JSX.Element; class?: string }) {
  return <View class={join("flex-row flex-wrap items-center gap-2", props.class)}>{props.children}</View>;
}
