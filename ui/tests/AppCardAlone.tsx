// The card of the app a task built, on its own, for app-card.test.tsx. The app never opens it.
import { mount, View } from "nsh";
import { Window } from "nsh/desktop";
import { hub, session } from "../hub";
import { AppCard } from "../screens/AppCard";

function Alone() {
  hub.set("https://hub.test");
  session.set({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" } as never);
  return (
    <View class="p-4">
      <AppCard thread="th_1" running={false} />
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
