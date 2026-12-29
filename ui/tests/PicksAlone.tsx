// What a task lets a person change, alone on a page, for picks.test.tsx. The app never opens it.
import { mount, signal, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "../components";
import { hub, session } from "../hub";
import { Picks } from "../screens/Picks";

const option = (id: string, now: string, values: string[]) => ({ id, name: id, type: "select", currentValue: now, options: values.map((value) => ({ value, name: value })) });

function Alone() {
  hub.set("https://hub.test");
  session.set({ token: "t", user: { id: "u", display_name: "Ada" }, org: { id: "o", name: "Lab" }, role: "owner" } as never);
  const mode = signal("bypassPermissions");
  const awake = signal(true);
  const state = () => ({
    current_mode_id: mode(),
    modes: ["default", "acceptEdits", "plan", "bypassPermissions"].map((id) => ({ id, name: id })),
    config_options: [option("model", "auto", ["auto", "claude-opus-5"]), option("effort", "high", ["default", "low", "high"])],
  });
  return (
    <View class="flex-1 gap-4 bg-background p-4">
      <Picks threadId="th_1" session={state()} awake={awake()} agent="Teumi" />
      <Button testID="taken" label="Taken" onPress={() => mode.set("default")} />
      <Button testID="sleep" label="Sleep" onPress={() => awake.set(false)} />
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
