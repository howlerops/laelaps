// The trail and the lines it runs beside, on their own, for trail.test.tsx. The app never opens it.
import { mount, platform, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "../components";
import type { Step } from "../progress";
import { GettingReady, StepLine } from "../screens/Session";

const step = (key: Step["key"], late = false): Step => ({ key, text: `The step ${key}`, since: 0, limitMs: 30_000, late, lateText: "It is late.", retry: "wake", signin: key === "starting" });

function Alone() {
  const shown = signal<Step | null>(null);
  const live = signal(true);
  const note = signal("");
  const ready = signal(0);
  const press = (label: string, run: () => void) => <Button testID={label} size="sm" label={label} onPress={run} />;
  return (
    <View class="gap-2 p-4">
      <Text>{`Idiom: ${platform.idiom === "terminal" ? "terminal" : "drawn"}`}</Text>
      <View class="flex-row flex-wrap gap-2">
        {(["sending", "waking", "connecting", "starting", "waiting", "running", "thinking"] as const).map((key) => press(key, () => shown.set(step(key))))}
        {press("late", () => shown.set(step(shown()!.key, true)))}
        {press("line", () => live.set(!live()))}
        {press("ready", () => {
          shown.set(null);
          ready.set(ready() + 1);
        })}
      </View>
      <If when={shown()}>
        <StepLine step={shown()!} now={5000} live={live()} busy={false} note={note()} onRetry={() => note.set("It couldn't be woken.")} onSignin={() => note.set("The sign-in page.")} />
      </If>
      <If when={ready() > 0}>
        <GettingReady awake={ready() > 1} connected={ready() > 2} agent="Teumi" />
      </If>
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
