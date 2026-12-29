// The recorder of an idea and its files on their own, for recorder.test.tsx. The app never opens it.
import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { Window } from "nsh/desktop";
import { hub, session } from "../hub";
import { IdeaFiles } from "../screens/IdeaFiles";
import { askRecorder, canRecord, startRecording } from "../recorder";
import { RecordBar } from "../screens/Recorder";
import { Underway } from "../screens/Underway";

function Alone() {
  const there = signal(true);
  hub.set("https://hub.test");
  session.set({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" } as never);
  void askRecorder();
  return (
    <View class="p-4">
      <Button testID="leave" onPress={() => there.set(!there())}>
        <Text>Leave</Text>
      </Button>
      <If when={there()}>
        <Underway id="id_1" />
        <RecordBar id="id_1" />
        <If when={canRecord("id_1")}>
          <Button testID="record" onPress={() => void startRecording("id_1")}>
            <Text>Record</Text>
          </Button>
        </If>
        <IdeaFiles id="id_1" />
      </If>
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
