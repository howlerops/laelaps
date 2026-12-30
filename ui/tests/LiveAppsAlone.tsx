// The list of the apps on the internet, on its own, for app-card.test.tsx. The app never opens it.
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { hub, session } from "../hub";
import { LiveApps } from "../screens/LiveApps";

function Alone() {
  hub.set("https://hub.test");
  session.set({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" } as never);
  return (
    <View class="p-4">
      <LiveApps />
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
