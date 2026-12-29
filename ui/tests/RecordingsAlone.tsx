// The recordings that become talks, beside the files of the idea, for recordings.test.tsx. The app never
// opens it.
import { mount, signal, View } from "nsh";
import { Window } from "nsh/desktop";
import { hub, session } from "../hub";
import { AddTo } from "../screens/AddTo";
import { IdeaFiles } from "../screens/IdeaFiles";
import { Recordings } from "../screens/Recordings";
import { Underway } from "../screens/Underway";

function Alone() {
  const ready = signal(false);
  hub.set("https://hub.test");
  session.set({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" } as never);
  ready.set(true);
  return (
    <View class="p-4">
      <If when={ready()}>
        <Underway id="id_1" />
        <AddTo id="id_1" />
        <Recordings id="id_1" />
        <IdeaFiles id="id_1" />
      </If>
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
