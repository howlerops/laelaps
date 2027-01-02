// "This Mac" in Settings, in the Mac app only (APPS-003): whether tasks can run on this computer, the
// folder they work in, and opening at login. The Mac app does the connecting (`macApp.ts`); nobody opens a
// terminal for it.

import type { JSX } from "nsh";
import { signal, Text, View } from "nsh";
import { Switch } from "nsh/base";
import { Button, SectionLabel } from "../components";
import { chooseFolder, connectMac, disconnectMac, macFolder, macLine, macState, newVersion, onMac, openAtLogin, opensAtLogin, restartIntoNew } from "../macApp";
import type { MacState } from "../thisMac";

/** What the line under it says: what it means for the person, or what to do. */
export function macHint(state: MacState): string {
  switch (state.at) {
    case "off":
      return "Connect it to run tasks on this computer, with the files on it.";
    case "adding":
      return "This takes a few seconds.";
    case "on":
      return "Tasks can run here while Laelaps is open. Closing its window leaves it open.";
    case "again":
      return state.why ? `It stopped: ${state.why}` : "It stopped and is started again.";
    case "elsewhere":
      return "Laelaps in a terminal on this Mac does this already. Close it there to have the app do it.";
    case "left":
      return state.hub ? `It is connected to ${state.hub.replace(/^https?:\/\//, "")}. Run laelaps logout in a terminal first.` : "Press Connect to add it again.";
    case "failed":
      return state.why;
  }
}

/** `/Users/ada/code/shop` as `~/code/shop`. */
export const shortPath = (path: string) => path.replace(/^\/Users\/[^/]+(?=\/|$)/, "~");

function Row(props: { title: string; detail: string; testID?: string; children?: JSX.Element }) {
  return (
    <View testID={props.testID} class="ml-4 min-h-14 flex-row items-center gap-3 border-t border-border py-2 pr-4 first:border-t-0">
      <View class="flex-1 gap-0.5">
        <Text class="text-body font-medium text-foreground max-wide:text-input">{props.title}</Text>
        <Text class="text-meta text-muted-foreground">{props.detail}</Text>
      </View>
      {props.children}
    </View>
  );
}

export function ThisMac() {
  const login = signal(false);
  void opensAtLogin().then(login.set);
  const connected = () => !["off", "left", "failed"].includes(macState().at);
  const setLogin = (on: boolean) =>
    void openAtLogin(on)
      .catch(() => {})
      .then(opensAtLogin)
      .then(login.set);
  return (
    <If when={onMac()}>
      <View testID="this-mac" class="gap-2">
        <SectionLabel class="px-4">This Mac</SectionLabel>
        <View class="overflow-hidden rounded-lg bg-card">
          <Row title={macLine(macState())} detail={macHint(macState())} testID="this-mac-state">
            {() =>
              connected() ? (
                <Button testID="this-mac-off" size="sm" label="Disconnect" onPress={() => void disconnectMac()} />
              ) : (
                <Button testID="this-mac-on" variant="primary" size="sm" label="Connect this Mac" onPress={() => void connectMac()} />
              )
            }
          </Row>
          <Row title="Folder" detail={macFolder() ? shortPath(macFolder()) : "~/Laelaps, made when it is first needed"}>
            <Button testID="this-mac-folder" size="sm" label="Change" onPress={() => void chooseFolder()} />
          </Row>
          <Row title="Open at login" detail="So this Mac is there without you thinking of it.">
            <Switch
              testID="this-mac-login"
              checked={login()}
              accessibilityLabel="Open at login"
              onChange={({ checked }) => setLogin(checked)}
              hitSlop={8}
              class="rounded-full focus-visible:outline-2 focus-visible:outline-ring"
              trackClass="h-6 w-10 rounded-full bg-border-strong p-0.5 transition-colors checked:bg-primary"
              thumbClass="size-5 rounded-full bg-background shadow-sm transition-transform checked:translate-x-4"
            />
          </Row>
          <If when={newVersion()}>
            <Row title={`Laelaps ${newVersion()} is ready`} detail="It opens the next time you start Laelaps.">
              <Button testID="this-mac-restart" size="sm" label="Restart now" onPress={() => void restartIntoNew()} />
            </Row>
          </If>
        </View>
      </View>
    </If>
  );
}
