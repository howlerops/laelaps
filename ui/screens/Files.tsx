// The photos and files that go with a message or a new task: the two buttons that pick them, and one
// chip for each with how its upload stands. Under a task's composer, in the home's box and in New task.

import { platform, Text, View } from "nsh";
import type { Attachments } from "../attachments";
import { IconButton, isWide } from "../components";

/** One chip per picked file: its name, its state in words, and a way to take it off. */
export function FileChips(props: { of: Attachments }) {
  return (
    <If when={props.of.list().length > 0}>
      <View class="flex-row flex-wrap gap-1.5 py-1">
        <Each of={props.of.list()} key={(file) => file.id}>
          {(file) => {
            const failed = () => file().status === "error";
            const state = () => (file().status === "uploading" ? "Uploading…" : failed() ? (file().error ?? "Failed") : "Ready");
            return (
              <View
                testID={`attachment-${file().name}`}
                accessibilityLabel={`${file().name}: ${state()}`}
                class={`h-7 max-w-full flex-row items-center gap-1.5 rounded-sm border bg-raised pl-3 pr-1 ${failed() ? "border-destructive" : "border-border"}`}
              >
                <Text class="shrink font-mono text-meta text-foreground truncate">{file().name}</Text>
                <Text class={`shrink-0 text-meta ${failed() ? "text-destructive" : "text-muted-foreground"}`}>{state()}</Text>
                <IconButton testID={`unattach-${file().name}`} icon="close" label={`Remove ${file().name}`} onPress={() => props.of.remove(file().id)} class="size-5" />
              </View>
            );
          }}
        </Each>
      </View>
    </If>
  );
}

/** "Attach a file" and "Add a photo"; `onNote` says why a pick did not work, and "" for a new one. A
 * terminal has no system picker, so the terminal app offers neither. `id` goes before their test ids. */
export function AttachButtons(props: { of: Attachments; onNote: (text: string) => void; id?: string }) {
  const pick = async (photo: boolean) => {
    props.onNote("");
    const problem = await (photo ? props.of.pickPhoto() : props.of.pickFiles());
    if (problem) props.onNote(problem);
  };
  return (
    <If when={platform.idiom !== "terminal"}>
      <IconButton testID={`${props.id ?? ""}attach`} icon="attach" label="Attach a file" large={!isWide()} onPress={() => void pick(false)} />
      <IconButton testID={`${props.id ?? ""}photo`} icon="image" label="Add a photo" large={!isWide()} onPress={() => void pick(true)} />
    </If>
  );
}
