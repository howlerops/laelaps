// Settings (standard §7): Notifications, Appearance (System / Dark / Light) and Account. Phase 3
// moves these into the person's settings file (§11); for now the appearance is kept in storage.

import type { JSX } from "nsh";
import { Text, View } from "nsh";
import { Button, ButtonRow, PaneBody, PaneHeader, SectionLabel } from "../components";
import type { Appearance } from "../config/defaults";
import { setAppearance, settings } from "../config/ui";
import { session } from "../hub";
import { disablePush, enablePush, push, pushNote } from "../push";
import { go } from "../store";

function Section(props: { label: string; children?: JSX.Element }) {
  return (
    <View class="gap-2">
      <SectionLabel>{props.label}</SectionLabel>
      <View class="gap-3 rounded-lg bg-card p-4">{props.children}</View>
    </View>
  );
}

const APPEARANCES: { id: Appearance; label: string }[] = [
  { id: "system", label: "System" },
  { id: "dark", label: "Dark" },
  { id: "light", label: "Light" },
];

export function Settings(props: { onSignOut: () => void }) {
  const on = () => push().permission === "granted" && !!push().subscription;
  return (
    <View class="flex-1">
      <PaneHeader title="Settings" onBack={() => go({ name: "home" })} />
      <PaneBody measure="form">
        <Section label="Notifications">
          {() =>
            !push().supported ? (
              <Text class="text-body text-muted-foreground">Not available here.</Text>
            ) : push().permission === "denied" ? (
              <Text class="text-body text-muted-foreground">Blocked in the browser's settings.</Text>
            ) : on() ? (
              <View class="flex-row items-center gap-3">
                <Text class="flex-1 text-body text-foreground">Notifications on</Text>
                <Button testID="notify-off" size="sm" label="Turn off" onPress={() => void disablePush("Notifications are off.")} />
              </View>
            ) : (
              <View class="flex-row items-center gap-3">
                <Text class="flex-1 text-body text-muted-foreground">Get a notification when something needs you.</Text>
                <Button testID="notify" variant="primary" size="sm" label="Enable notifications" onPress={() => void enablePush()} />
              </View>
            )
          }
          <If when={pushNote()}>
            <Text testID="push-note" class="text-meta text-muted-foreground">
              {pushNote()}
            </Text>
          </If>
        </Section>
        <Section label="Appearance">
          <ButtonRow>
            <Each of={APPEARANCES}>
              {(a) => (
                <Button
                  testID={`appearance-${a().id}`}
                  size="sm"
                  variant={settings().appearance === a().id ? "primary" : "secondary"}
                  selected={settings().appearance === a().id}
                  label={a().label}
                  onPress={() => void setAppearance(a().id)}
                />
              )}
            </Each>
          </ButtonRow>
        </Section>
        <Section label="Account">
          <View class="flex-row items-center gap-3">
            <View class="flex-1">
              <Text class="text-body font-medium text-foreground">{session()?.user?.display_name ?? "You"}</Text>
              <Text class="text-meta text-muted-foreground">{session()?.org?.name ?? ""}</Text>
            </View>
            <Button testID="settings-signout" size="sm" label="Sign out" onPress={props.onSignOut} />
          </View>
        </Section>
      </PaneBody>
    </View>
  );
}
