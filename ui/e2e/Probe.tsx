// Asks hub.ts whether the origin in storage (`origin`) is a hub and shows `hub:true` or `hub:false`:
// a test file has no network (Bridge.tsx). Only the tests open it; `sm ui` never does.
import { mount, signal, Storage, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { isHub } from "../hub";

function Probe() {
  const out = signal("waiting");
  void Storage.getItem("origin").then(async (origin) => out.set(`hub:${await isHub(origin ?? "")}`));
  return (
    <View>
      <Text testID="out">{out()}</Text>
    </View>
  );
}

mount(() => <Window id="main">{Probe}</Window>);
