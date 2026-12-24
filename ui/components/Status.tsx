// The status marks (standard §3): a mark, the gold "Waiting for you", and a name's letter tile. They take
// their look from ui/status.ts only, so a state means the same thing on every screen.

import { platform, Text, View } from "nsh";
import { STATUS, type Status } from "../status";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

const DOT_BG: Record<string, string> = {
  attention: "bg-attention",
  working: "bg-working",
  done: "bg-done",
  "muted-foreground": "bg-muted-foreground",
  destructive: "bg-destructive",
  subtle: "bg-subtle",
};
const DOT_BORDER: Record<string, string> = {
  attention: "border-attention",
  working: "border-working",
  done: "border-done",
  "muted-foreground": "border-muted-foreground",
  destructive: "border-destructive",
  subtle: "border-subtle",
};
const DOT_TEXT: Record<string, string> = {
  attention: "text-attention",
  working: "text-working",
  done: "text-done",
  "muted-foreground": "text-muted-foreground",
  destructive: "text-destructive",
  subtle: "text-subtle",
};

/** The mark for a state, in a 16 px box; `label` overrides what screen readers say ("Online"). */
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
        if (i.mark === "hollow") return <View class={join("size-2 rounded-full border-[1.5px]", DOT_BORDER[i.tone])} />;
        if (i.mark === "filled") return <View class={join("size-2 rounded-full", DOT_BG[i.tone])} />;
        if (i.mark === "half")
          return (
            <View class={join("size-3 flex-row overflow-hidden rounded-full border-[1.5px] motion-safe:animate-spin", DOT_BORDER[i.tone])}>
              <View class={join("h-full w-1/2", DOT_BG[i.tone])} />
            </View>
          );
        return <Text class={join("font-mono text-row font-medium leading-none", DOT_TEXT[i.tone])}>{i.glyph}</Text>;
      }}
    </View>
  );
}

/** Gold words for what waits on a person ("Waiting for you"); other states have none (§3). */
export function Pill(props: { label: string; testID?: string }) {
  return (
    <Text testID={props.testID} class="shrink-0 text-meta font-medium text-attention">
      {props.label}
    </Text>
  );
}

/** A count beside a section label ("Needs you  2"). */
export function Count(props: { value: number; attention?: boolean }) {
  return <Text class={join("text-meta font-medium", props.attention ? "text-attention" : "text-muted-foreground")}>{String(props.value)}</Text>;
}

/** A soft square with a name's first letter: 20 px in dense rows, 28 px on phones. */
export function LetterTile(props: { name: string; size?: "sm" | "lg"; dim?: boolean }) {
  const letter = () => (props.name.trim()[0] ?? "?").toUpperCase();
  if (platform.idiom === "terminal") return <Text class="font-semibold">{letter()}</Text>;
  return (
    <View
      accessibilityElementsHidden
      class={join("items-center justify-center rounded-sm bg-raised", props.size === "lg" ? "size-7" : "size-5", props.dim && "opacity-50")}
    >
      <Text class={join("font-semibold text-muted-foreground", props.size === "lg" ? "text-row" : "text-label")}>{letter()}</Text>
    </View>
  );
}
