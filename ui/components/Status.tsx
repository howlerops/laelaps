// The status marks (standard §3): a dot, the "Needs you" pill, and a name's letter tile. They take
// their look from ui/status.ts only, so a state means the same thing on every screen.

import { platform, Text, View } from "nsh";
import { STATUS, type Status } from "../status";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

const DOT_BG: Record<string, string> = {
  attention: "bg-attention",
  working: "bg-working",
  "muted-foreground": "bg-muted-foreground",
  destructive: "bg-destructive",
  subtle: "bg-subtle",
};
const DOT_BORDER: Record<string, string> = {
  attention: "border-attention",
  working: "border-working",
  "muted-foreground": "border-muted-foreground",
  destructive: "border-destructive",
  subtle: "border-subtle",
};
const DOT_TEXT: Record<string, string> = {
  attention: "text-attention",
  working: "text-working",
  "muted-foreground": "text-muted-foreground",
  destructive: "text-destructive",
  subtle: "text-subtle",
};

/** An 8 px dot for a state; `label` overrides what screen readers say ("Online"). */
export function StatusDot(props: { status: Status; label?: string; class?: string; testID?: string }) {
  const info = () => STATUS[props.status];
  if (platform.idiom === "terminal") {
    return <Text testID={props.testID} class={DOT_TEXT[info().tone]} accessibilityLabel={props.label ?? info().label}>{info().glyph}</Text>;
  }
  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.label ?? info().label}
      class={join("size-4 items-center justify-center", props.class)}
    >
      {() => {
        const i = info();
        if (i.dot === "hollow") return <View class={join("size-2 rounded-full border-[1.5px]", DOT_BORDER[i.tone])} />;
        if (i.dot === "check") return <Text class={join("text-label font-semibold", DOT_TEXT[i.tone])}>✓</Text>;
        if (i.dot === "pulse")
          return (
            <View class="size-3 items-center justify-center">
              <View class={join("absolute size-3 rounded-full opacity-30 motion-safe:animate-ping", DOT_BG[i.tone])} />
              <View class={join("size-2 rounded-full", DOT_BG[i.tone])} />
            </View>
          );
        return <View class={join("size-2 rounded-full", DOT_BG[i.tone])} />;
      }}
    </View>
  );
}

/** The amber "Needs you" pill; other states have no pill (§3). In a terminal, `[Needs you]`. */
export function Pill(props: { label: string; testID?: string }) {
  if (platform.idiom === "terminal") return <Text testID={props.testID} class="text-attention">{`[${props.label}]`}</Text>;
  return (
    <View testID={props.testID} class="h-5 justify-center rounded-sm bg-attention-bg px-2">
      <Text class="text-meta font-medium text-attention">
        {props.label}
      </Text>
    </View>
  );
}

/** A count beside a section label ("Needs you  2"). */
export function Count(props: { value: number; attention?: boolean }) {
  return <Text class={join("text-meta font-medium", props.attention ? "text-attention" : "text-muted-foreground")}>{String(props.value)}</Text>;
}

// Eight muted hues (teal, orange, blue, violet, green, rose, amber, slate), dark enough for a white
// letter at AA. A name always gets the same one.
const HUES = ["#1f8a7f", "#b2551f", "#2f6fb8", "#6a4fc0", "#3a8a3e", "#b23a5c", "#9a6a12", "#55606e"];

export function hueOf(name: string): string {
  let hash = 0;
  for (const ch of name) hash = (hash * 31 + ch.codePointAt(0)!) >>> 0;
  return HUES[hash % HUES.length];
}

/** A rounded square with a name's first letter: 20 px in dense rows, 28 px on phones. */
export function LetterTile(props: { name: string; size?: "sm" | "lg"; dim?: boolean }) {
  const letter = () => (props.name.trim()[0] ?? "?").toUpperCase();
  if (platform.idiom === "terminal") return <Text class="font-semibold">{letter()}</Text>;
  return (
    <View
      accessibilityElementsHidden
      class={join(
        "items-center justify-center rounded-sm",
        props.size === "lg" ? "size-7" : "size-5",
        props.dim && "opacity-50",
      )}
      style={{ backgroundColor: hueOf(props.name) }}
    >
      <Text class={join("font-semibold text-white", props.size === "lg" ? "text-row" : "text-label")}>{letter()}</Text>
    </View>
  );
}
