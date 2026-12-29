// What was just added to an idea and is still on its way (IDEA-042): each upload with how far it is, and why
// a file or a recording did not go. It stands at the top of the idea, in sight wherever a person is in it.

import { View } from "nsh";
import { Meta } from "../components";
import { uploadsOf } from "../ideaFiles";
import { Sending } from "./IdeaFiles";
import { RecordNote, recordSays } from "./Recorder";

export function Underway(props: { id: string }) {
  const sending = uploadsOf(props.id);
  return (
    <If when={sending.list().length > 0 || !!sending.unpicked() || !!recordSays(props.id)}>
      <View testID="idea-underway" class="border-b border-border px-4 py-1 wide:px-6">
        <If when={!!sending.unpicked()}>
          <Meta testID="unpicked" class="py-1">
            {sending.unpicked()}
          </Meta>
        </If>
        <RecordNote id={props.id} />
        <Each of={sending.list()} key={(u) => u.key}>
          {(u) => <Sending upload={u()} again={sending.again(u())} onAgain={() => void sending.retry(u())} onDrop={() => void sending.remove(u())} />}
        </Each>
      </View>
    </If>
  );
}
