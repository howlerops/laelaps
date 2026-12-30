// What a person can do after a run ended in an error, on its own, for failures.test.tsx. The app never
// opens it.
import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";
import { Button } from "../components";
import { AfterFailure } from "../screens/Session";
import { failureOf } from "../transcript";

const SAID: Record<string, string> = {
  none: "harness_missing: the agent's session ended before it read this: the agent isn't signed in in this workspace. Sign in again here, then send your message again.",
  stopped: "the agent stopped. Send it again to try once more.",
  unsaid: "could not start the agent: the connection closed",
  limit: "429 rate limit",
};

function Alone() {
  const said = signal("none");
  const cloud = signal(true);
  const here = signal(true);
  const pressed = signal("");
  return (
    <View class="gap-2 p-4">
      <View class="flex-row flex-wrap gap-2">
        {Object.keys(SAID).map((key) => <Button testID={key} size="sm" label={key} onPress={() => said.set(key)} />)}
        <Button testID="cloud" size="sm" label="cloud" onPress={() => cloud.set(!cloud())} />
        <Button testID="here" size="sm" label="here" onPress={() => here.set(!here())} />
      </View>
      <AfterFailure
        failure={failureOf({ message: SAID[said()] }, "Teumi")}
        cloud={cloud()}
        here={here()}
        onSignin={() => pressed.set("sign in")}
        onCheck={() => pressed.set("check")}
        onAgain={() => pressed.set("again")}
        onRestart={() => pressed.set("restart")}
      />
      <Text testID="pressed">{`Pressed: ${pressed()}`}</Text>
    </View>
  );
}

mount(() => <Window id="main">{Alone}</Window>);
