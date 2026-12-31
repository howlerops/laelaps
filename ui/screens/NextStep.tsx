// The one thing to do next with an idea, and what else Teumi can do now (IDEA-042). Where nothing was
// said yet it is a sentence and its buttons; under a conversation it is the buttons alone.

import { Text, View } from "nsh";
import { Button, isWide } from "../components";
import type { Next, Step } from "../next";
import { BuildModel } from "./Build";

export function NextStep(props: { next: Next; small?: boolean; onPick: (hand: Step["hand"]) => void }) {
  return (
    <View testID="next-step" class="gap-3">
      <If when={!props.small}>
        <Text class="text-body leading-[1.5] text-foreground max-wide:text-input">{props.next.says}</Text>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <Each of={props.next.steps.map((step, i) => ({ step, lead: i === 0 && !props.small }))} key={(s) => `${s.step.id} ${s.step.label} ${s.lead}`}>
          {(s) => <One step={s().step} lead={s().lead} onPick={() => props.onPick(s().step.hand)} />}
        </Each>
      </View>
      <If when={props.next.steps.some((step) => step.id === "build-it")}>
        <BuildModel />
      </If>
    </View>
  );
}

function One(props: { step: Step; lead: boolean; onPick: () => void }) {
  return <Button testID={`next-${props.step.id}`} action={props.step.id} variant={props.lead ? "primary" : "secondary"} size={isWide() ? "sm" : "md"} label={props.step.label} onPress={props.onPick} />;
}
