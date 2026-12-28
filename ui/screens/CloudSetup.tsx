// Teumi in the cloud, for ideas (IDEA-035): what has to be there before the first question is a
// sign-in to copy. The computer itself is made by that question.

import { effect, Text, untracked, View } from "nsh";
import { Button, isWide, Meta } from "../components";
import { SigninButton, SigninNotes, useSignins } from "./signins";

/** Says what asking in the cloud means, and signs in when nothing is signed in yet. `again`: a new
 * cloud computer takes the place of the one there is, with a new sign-in if the old one ended. `onReady`
 * gets the workspace whose sign-in is copied, or "" while there is none. `made`: the machine there is. */
export function CloudSetup(props: { idea: string; again: boolean; made?: string | null; onReady: (workspace: string) => void }) {
  const s = useSignins({ idea: props.idea }, undefined, () => props.made);
  const size = () => (isWide() ? "sm" : "md");
  const on = () => s.stateOf("claude") === "on" || s.stateOf("chatgpt") === "on";
  const unread = () => s.stateOf("claude") === "unknown";
  const checking = () => !on() && (s.stateOf("claude") === "checking" || s.stateOf("chatgpt") === "checking");
  effect(() => {
    // Unread: the hub looks again when it makes the computer.
    const from = on() || unread() ? s.source() : "";
    untracked(() => props.onReady(from));
  });
  return (
    <View testID="ask-cloud-setup" class={`gap-3 rounded-md border-2 p-4 ${on() ? "border-border" : "border-attention"}`}>
      <View class="gap-1">
        <Text class="text-body font-semibold text-foreground max-wide:text-input">{!on() ? "Teumi needs your sign-in" : props.again ? "Your next question starts a new cloud computer" : "Ready to answer from the cloud"}</Text>
        <Text class="text-row leading-[1.45] text-muted-foreground">
          {on() && props.again
            ? "If Teumi's sign-in ended, sign in again first. What Teumi said about your ideas in the cloud can still be read, and each conversation starts over. Your pages, talks and files stay as they are."
            : on()
              ? `Your first question starts a cloud computer for your ideas. Teumi runs there on your ${s.stateOf("claude") === "on" ? "Claude" : "ChatGPT"} plan, and it sleeps when you stop asking.`
              : "You sign in once. Teumi then answers about every idea from the cloud, on your own plan, with your computer off."}
        </Text>
      </View>
      <If when={checking()}>
        <Meta testID="ask-cloud-checking">Checking your sign-ins…</Meta>
      </If>
      <If when={on() && props.again}>
        {() => <SigninButton of={s} kind={s.stateOf("claude") === "on" ? "claude" : "chatgpt"} testID="ask-signin-again" size={size()} />}
      </If>
      <If when={!on() && !checking()}>
        <View class="gap-2">
          {() => <SigninButton of={s} kind="claude" testID="ask-signin-claude" size={size()} />}
          <Button testID="ask-signin-chatgpt" variant="ghost" size={size()} class="self-start" label="Use ChatGPT instead" disabled={!!s.signinStep()} onPress={() => void s.signIn("chatgpt")} />
        </View>
      </If>
      <SigninNotes of={s} />
    </View>
  );
}
