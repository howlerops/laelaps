// The answers to what an agent just asked, one press each (IDEA-041), under the conversation of an idea
// and of a task. The box below them takes any other answer.

import { Text, View } from "nsh";
import { JUST_DECIDE } from "../answers";
import { Button, isWide, RowButton } from "../components";

export function Answers(props: { answers: string[]; disabled?: boolean; onPick: (words: string) => void }) {
  return (
    <View testID="answers" class="gap-2">
      <Each of={props.answers.map((words, i) => ({ words, i }))} key={(a) => `${a.i} ${a.words}`}>
        {(a) => (
          <RowButton
            testID={`answer-${a().i + 1}`}
            action="answer-teumi"
            about={`“${a().words}”`}
            accessibilityLabel={a().words}
            disabled={props.disabled}
            onPress={() => props.onPick(a().words)}
            class="min-h-10 flex-row items-center rounded-md border border-border bg-raised px-3 py-2 hover:bg-accent active:bg-accent max-wide:min-h-12"
          >
            <Text class="flex-1 text-body leading-[1.45] text-foreground max-wide:text-input">{a().words}</Text>
          </RowButton>
        )}
      </Each>
      <Button testID="answer-decide" action="just-decide" variant="ghost" size={isWide() ? "sm" : "md"} class="self-start" label={JUST_DECIDE} disabled={props.disabled} onPress={() => props.onPick(JUST_DECIDE)} />
    </View>
  );
}
