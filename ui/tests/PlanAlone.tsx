// The conversation of a task with a plan, alone on a page: plan.test.tsx moves it on.
import { mount, signal, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button, Transcript } from "../components";
import type { Item, PlanPoint } from "../transcript";

function Alone() {
  const done = signal(1);
  const running = signal(true);
  const points = (): PlanPoint[] =>
    ["Read what is there", "Change the page", "Check it"].map((text, i) => ({ text, status: i < done() ? "completed" : i === done() ? "in_progress" : "pending" }));
  const items = (): Item[] => [
    { id: "user:m1", key: "m1", kind: "user", seq: 1, text: "Make the page calmer" },
    { id: "plan:t1", key: "t1", kind: "plan", seq: 2, plan: points() },
    { id: "tool:c1", key: "c1", kind: "tool", seq: 3, title: "cargo test", toolKind: "execute", args: { command: "cargo test" }, status: running() ? "in_progress" : "completed" },
  ];
  return (
    <View class="flex-1 gap-4 bg-background p-4">
      <Transcript items={items()} running={running()} agent="Teumi" />
      <Button testID="next" label="Next" onPress={() => done.set(done() + 1)} />
      <Button testID="finish" label="Finish" onPress={() => running.set(false)} />
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
