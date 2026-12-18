// One open approval with its options (standard §6 ApprovalCard, first cut): what the agent asks,
// then Deny (secondary) and Allow (primary) pills; the note under it says what became of the answer.
// Phase 2 adds the mono command block, the risk line and the A / D keys.

import { signal, Text, View } from "nsh";
import { Button, ButtonRow } from "../components/Button";
import { answer, type InterruptOption } from "../hub";
import { answered, refresh } from "../store";

const allows = (o: InterruptOption) => /^allow|^approve|^accept/i.test(o.kind ?? "") || /^(allow|approve|yes|accept)/i.test(o.name);

export function Approval(props: { threadId: string; interruptId: string; title: string; options: InterruptOption[]; class?: string }) {
  const note = signal("");
  const busy = signal(false);
  const done = signal(false);
  // Deny first, Allow last: the primary action sits at the end of the row (§5 sketch).
  const ordered = () => [...props.options].sort((a, b) => Number(allows(a)) - Number(allows(b)));
  return (
    <View class={["gap-2", props.class].filter(Boolean).join(" ")}>
      <If when={props.title}>
        <Text class="text-body text-foreground">{props.title}</Text>
      </If>
      <ButtonRow>
        <Each of={ordered()}>
          {(option) => (
            <Button
              testID={`answer-${props.interruptId}-${option().option_id}`}
              label={option().name}
              size="sm"
              variant={allows(option()) ? "primary" : "secondary"}
              disabled={busy() || done()}
              onPress={async () => {
                if (busy() || done()) return;
                busy.set(true);
                note.set("Sending…");
                const said = await answer(props.threadId, props.interruptId, option());
                note.set(said);
                answered.set(said);
                done.set(!said.startsWith("Could not") && !said.startsWith("No connection"));
                busy.set(false);
                void refresh();
              }}
            />
          )}
        </Each>
      </ButtonRow>
      <If when={note()}>
        <Text class="text-meta text-muted-foreground">{note()}</Text>
      </If>
    </View>
  );
}
