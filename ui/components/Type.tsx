// Text styles (standard §4 Type): every screen sets its words through these, never a raw size.
// Sizes are tokens (theme.json `text-*`), so a person's theme or font-size setting reaches them.

import type { JSX } from "nsh";
import { Text } from "nsh";

type Props = { children?: JSX.Element; class?: string; testID?: string; truncate?: boolean };

const join = (...parts: (string | undefined | false)[]) => parts.filter(Boolean).join(" ");

/** Page and pane titles: 20 px, 600, tight tracking. */
export function Title(props: Props) {
  return (
    <Text testID={props.testID} role="header" class={join("text-title font-semibold leading-[1.2] tracking-[-0.02em] text-foreground", props.class)}>
      {props.children}
    </Text>
  );
}

/** The sign-in title and the phone home's large title: 28 px. */
export function Display(props: Props) {
  return (
    <Text testID={props.testID} role="header" class={join("text-display font-semibold leading-[1.2] tracking-[-0.02em] text-foreground", props.class)}>
      {props.children}
    </Text>
  );
}

/** Body copy: 14 px on desktop, 16 px on phones. */
export function Body(props: Props) {
  return (
    <Text testID={props.testID} class={join("text-body max-wide:text-input leading-[1.45] text-foreground", props.truncate && "truncate", props.class)}>
      {props.children}
    </Text>
  );
}

/** Secondary words: meta lines, help text, ages. 12 px, `muted`. */
export function Meta(props: Props) {
  return (
    <Text testID={props.testID} class={join("text-meta leading-[1.45] text-muted-foreground", props.truncate && "truncate", props.class)}>
      {props.children}
    </Text>
  );
}

/** A muted body-size line (empty states, notes). */
export function Note(props: Props) {
  return (
    <Text testID={props.testID} class={join("text-body max-wide:text-input leading-[1.45] text-muted-foreground", props.truncate && "truncate", props.class)}>
      {props.children}
    </Text>
  );
}

/** Section labels in sidebars and grouped lists: 11 px, 500, `muted`. */
export function SectionLabel(props: Props) {
  return (
    <Text testID={props.testID} role="header" class={join("text-label font-medium tracking-[0.02em] text-muted-foreground", props.class)}>
      {props.children}
    </Text>
  );
}

/** Agent output and codes: Geist Mono 13 px. */
export function Mono(props: Props) {
  return (
    <Text testID={props.testID} class={join("font-mono text-row leading-[1.5] text-foreground", props.class)}>
      {props.children}
    </Text>
  );
}
