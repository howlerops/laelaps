// Buttons (standard §6): pills, as Rex draws them. `primary` is ink on light and paper on dark;
// amber is never a button colour (§2.2). Icons are template images tinted by token, and a glyph in
// a terminal.

import type { JSX } from "nsh";
import { Image, platform, Text, View } from "nsh";
import { Button as BaseButton, Tooltip } from "nsh/base";
import attach from "../icons/attach.svg";
import back from "../icons/back.svg";
import chevron from "../icons/chevron.svg";
import chevronDown from "../icons/chevron-down.svg";
import close from "../icons/close.svg";
import hound from "../icons/hound.svg";
import image from "../icons/image.svg";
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
  secondary: "border border-border bg-raised text-foreground hover:border-border-strong active:bg-accent",
  ghost: "text-foreground hover:bg-accent active:bg-accent",
  destructive: "bg-destructive text-primary-foreground hover:bg-destructive/90 active:bg-destructive/80",
};
const SIZE: Record<Size, string> = {
  sm: "h-7 px-3 text-meta",
  md: "h-9 px-4 text-body",
  lg: "h-11 px-5 text-body",
};
const FOCUS = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-ring";

export type ButtonProps = {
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
        "flex-row items-center justify-center gap-2 rounded-full font-medium transition-colors disabled:opacity-40",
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

/** A 28 px square ghost button with one icon (44 px round with `large`); its label is the tooltip on
 * desktops and what screen readers say. */
export function IconButton(props: {
  icon: IconName;
  label: string;
  testID?: string;
  onPress?: () => void;
  disabled?: boolean;
  class?: string;
  large?: boolean;
}) {
  return (
    <BaseButton
      testID={props.testID}
      disabled={props.disabled}
      accessibilityLabel={props.label}
      onPress={props.onPress}
      hitSlop={props.large ? 0 : 8}
      class={join(
        props.large ? "size-11 rounded-full" : "size-7 rounded-sm",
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

/** Which glyph the app mark shows. "letter" (an "L") is the default. "hound" (icons/hound.svg, a
 * 16 × 16 running hound) is a first cut of Laelaps's own mark.
 * TODO(laelaps mark): a pixel hound drawn to match Teumi, modron's fox kit (16 × 16, flat colours,
 * a gold accent); then make it the default here and in the terminal glyph (standard §7). */
export type MarkGlyph = "letter" | "hound";
export const DEFAULT_MARK: MarkGlyph = "letter";

/** The app mark (standard §5, §7): a rounded tile with an "L" (or the hound) in `primary-fg` on
 * `primary`; 32 px on the sign-in card, 20 px in the sidebar's header. */
export function AppMark(props: { size?: "sm" | "lg"; glyph?: MarkGlyph }) {
  if (platform.idiom === "terminal") return <Text class="font-semibold text-foreground">L</Text>;
  const lg = props.size === "lg";
  return (
    <View accessibilityElementsHidden class={join("items-center justify-center bg-primary", lg ? "size-8 rounded-md" : "size-5 rounded-sm")}>
      {(props.glyph ?? DEFAULT_MARK) === "hound" ? (
        <Image src={hound} class={join("tint-primary-foreground", lg ? "size-6" : "size-4")} />
      ) : (
        <Text class={join("font-semibold leading-[1.2] text-primary-foreground", lg ? "text-input" : "text-label")}>L</Text>
      )}
    </View>
  );
}

/** A row of buttons, gap 8. */
export function ButtonRow(props: { children?: JSX.Element; class?: string }) {
  return <View class={join("flex-row flex-wrap items-center gap-2", props.class)}>{props.children}</View>;
}
