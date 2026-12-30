// The pull requests of a task on their own, for pull-cards.test.tsx. The app never opens it.
import { mount, signal, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "../components";
import { hub, session, type ThreadLink } from "../hub";
import { PullCards } from "../screens/PullCards";

function Alone() {
  const running = signal(false);
  hub.set("https://hub.test");
  session.set({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" } as never);
  const link = { kind: "pull_request", url: "https://github.com/acme/bars/pull/1", repo: "acme/bars", number: 1 } as ThreadLink;
  return (
    <View class="gap-2 p-4">
      <Button testID="run" size="sm" label="Run" onPress={() => running.set(!running())} />
      <PullCards thread="th_1" links={[link]} running={running()} onOpen={() => {}} />
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
