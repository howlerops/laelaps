// A conversation several people wrote in, on its own, for people.test.tsx. The app never opens it.
import { mount, signal, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "../components";
import { Transcript } from "../components/Transcript";
import type { Item } from "../transcript";

const ada = { id: "u", name: "Ada", person: true };
const kim = { id: "u2", name: "Kim", person: true };
const mine = [
  { kind: "user", key: "m1", text: "Sort the list.", by: ada },
  { kind: "interrupt", key: "i1", title: "ls", outcome: { type: "option", option_id: "allow" }, options: [{ option_id: "allow", name: "Allow", kind: "allow_once" }], by: ada },
] as unknown as Item[];
const theirs = [{ kind: "user", key: "m2", text: "And show the steps.", by: kim }] as unknown as Item[];

function Alone() {
  const items = signal<Item[]>(mine);
  return (
    <View class="gap-2 p-4">
      <Button testID="more" size="sm" label="Kim writes" onPress={() => items.set([...mine, ...theirs])} />
      <Transcript items={items()} running={false} agent="Teumi" me="u" />
    </View>
  );
}

mount(() => (
  <Window title="People">
    <Alone />
  </Window>
));
