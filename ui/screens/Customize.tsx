// "Make it yours" in the app (standard §11): where the UI in use comes from (Settings' "Your UI"
// group), the reset dialog, and the safe-mode banner.

import { openUrl, Text, View } from "nsh";
import { Button, ButtonRow, Dialog } from "../components";
import { leaveSafeMode, profileInfo, resetProfile, safeMode } from "../config/profile";
import { session } from "../hub";
import { age } from "../status";

/** The guide to the files (written with `sm ui`, UX-004). */
export const CUSTOMIZING_URL = "https://github.com/howlerops/laelaps/blob/main/docs/ux/customizing.md";

const updated = (ms: number) => {
  const a = age(new Date(ms).toISOString());
  return a === "now" ? "updated just now" : a ? `updated ${a} ago` : "";
};

/** One line on where the UI comes from: the hub's profile (version, when), the local folder, or the
 * defaults. */
export function profileLine(): string {
  const info = profileInfo();
  if (safeMode()) return "Safe mode: built-in look and layout.";
  if (!info) return "The built-in look and layout.";
  if (info.source === "folder") return `Customized by your UI folder · ${info.path}`;
  return ["Customized by your UI profile", `version ${info.version}`, updated(info.updatedAt)].filter(Boolean).join(" · ");
}

/** "Reset to defaults?": deletes the hub's copy of the profile (DELETE /v1/ui/profile). */
export function ResetDialog(props: { open: boolean; onClose: () => void }) {
  let busy = false;
  return (
    <Dialog open={props.open} onClose={props.onClose} title="Reset your UI to the defaults?" testID="reset-ui-dialog">
      <Text class="text-body text-muted-foreground">
        Your theme, layout, keys and commands saved with Laelaps are deleted, here and on your other devices. The files on your computers stay; `laelaps ui push` puts them back.
      </Text>
      <ButtonRow class="justify-end">
        <Button testID="reset-ui-cancel" label="Cancel" onPress={props.onClose} />
        <Button
          testID="reset-ui-confirm"
          variant="destructive"
          label="Reset"
          onPress={() => {
            if (busy) return;
            busy = true;
            void resetProfile().then(() => {
              busy = false;
              props.onClose();
            });
          }}
        />
      </ButtonRow>
    </Dialog>
  );
}

export const openCustomizing = () => void openUrl(CUSTOMIZING_URL).catch(() => {});

/** The banner across the top while in safe mode. */
export function SafeBanner(props: { onReset: () => void }) {
  return (
    <View testID="safe-banner" class="flex-row flex-wrap items-center gap-2 border-b border-border bg-raised px-4 py-2">
      <Text class="flex-1 text-meta font-medium text-foreground">Safe mode · Your UI profile is off</Text>
      <If when={!!session()}>
        <Button testID="safe-reset" size="sm" label="Reset my UI profile" onPress={props.onReset} />
      </If>
      <Button testID="safe-leave" size="sm" variant="ghost" label="Leave safe mode" onPress={() => void leaveSafeMode()} />
    </View>
  );
}
