// Recording a talk on an idea's page (IDEA-018), which starts from Add (AddTo.tsx): the bar at the top of the
// page while it goes on, which stays in sight wherever a person is in the idea.

import { cleanup, signal, Text, View } from "nsh";
import { Button, isWide, Meta } from "../components";
import { clock } from "../ideaFiles";
import { downloadUnsaved, dropUnsaved, keepRecording, leaveAsking, permission, recorderHidden, recorderNote, recorderShown, recording, saveAgain, unsaved, stopRecording } from "../recorder";
import { type Arriving, dropUpload } from "../uploads";

/** Whether this page is recording for the idea. */
const here = (id: string) => recording()?.idea === id;

/** What went wrong with the last recording, if anything did. */
export const recordSays = (id: string) => (unsaved()?.idea === id ? unsaved()!.text : recorderNote().idea === id ? recorderNote().text : "");

export function RecordNote(props: { id: string }) {
  const text = () => recordSays(props.id);
  return (
    <If when={!!text()}>
      <View class="gap-2 py-1">
        <Meta testID="record-note">{text()}</Meta>
        <If when={unsaved()?.idea === props.id}>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button testID="record-again" action="save-recording" variant="primary" size={isWide() ? "sm" : "md"} label="Try again" onPress={() => void saveAgain()} />
            <Button testID="record-download" action="download-recording" size={isWide() ? "sm" : "md"} label="Download it" onPress={() => void downloadUnsaved().catch(() => {})} />
            <Button testID="record-drop" action="drop-recording" variant="ghost" size={isWide() ? "sm" : "md"} label="Remove it" onPress={() => void dropUnsaved()} />
          </View>
        </If>
      </View>
    </If>
  );
}

/** How loud it is, in five steps: enough to see that one is heard. */
function Level(props: { level: number }) {
  const steps = () => Math.min(5, Math.ceil(Math.sqrt(props.level) * 5));
  return (
    <View class="h-4 flex-row items-end gap-0.5" accessibilityLabel="How loud you are">
      <Each of={[1, 2, 3, 4, 5]} key={(n) => n}>
        {(n) => <View class={`w-1 rounded-full ${n() <= steps() ? "bg-foreground" : "bg-border"}`} style={{ height: 4 + n() * 2 }} />}
      </Each>
    </View>
  );
}

export function RecordBar(props: { id: string }) {
  // Whoever leaves the idea stops talking to it. What was said is saved.
  recorderShown(props.id);
  cleanup(() => recorderHidden(props.id));
  const now = () => recording()!;
  const says = () => {
    if (now().state === "saving") return now().waiting ? "No connection. Keep this page open: the end of it is still here." : "Saving…";
    if (now().waiting) return "No connection. Go on talking: it is kept on this page, and saved once the connection is back.";
    if (now().quiet) return "The microphone gives no sound. Is it muted, or does another app use it?";
    return now().talk ? "Say it as it comes. Press Done, and Teumi gets it." : "Saved as you talk. Keep this page open.";
  };
  return (
    <>
    <If when={permission()?.idea === props.id && !here(props.id)}>
      <View testID="record-asks" class="flex-row items-center gap-3 border-b border-border bg-raised px-4 py-3">
        <View class="flex-1 gap-0.5">
          <Text class="text-body font-medium text-foreground max-wide:text-input">Your browser asks for the microphone</Text>
          <Meta>{`Allow it there, and you can ${permission()?.talk ? "talk" : "record"}. Nothing is heard until then.`}</Meta>
        </View>
        <Button testID="record-leave" action="leave-microphone" size={isWide() ? "sm" : "md"} label="Not now" onPress={leaveAsking} />
      </View>
    </If>
    <If when={here(props.id)}>
      <View testID="record-bar" class="flex-row items-center gap-3 border-b border-border bg-raised px-4 py-3">
        <View class={`size-2.5 rounded-full ${now().state === "on" ? "bg-destructive" : "bg-border"}`} />
        <View class="flex-1 gap-0.5">
          <View class="flex-row items-center gap-3">
            <Text testID="record-clock" class="text-body font-medium text-foreground tabular-nums max-wide:text-input">{`${now().talk ? "Listening" : "Recording"} ${clock(now().seconds)}`}</Text>
            <If when={now().state === "on" && now().level !== null}>
              <Level level={now().level ?? 0} />
            </If>
          </View>
          <Meta testID="record-says">{says()}</Meta>
        </View>
        <If when={now().state === "on"}>
          <Button testID="record-stop" action="stop-recording" variant="primary" size={isWide() ? "sm" : "md"} label={now().talk ? "Done" : "Stop"} accessibilityLabel={now().talk ? "Done talking" : "Stop recording"} onPress={stopRecording} />
        </If>
      </View>
    </If>
    </>
  );
}

/** A recording whose page was closed, or that goes on elsewhere. */
export function LostRecording(props: { id: string; file: Arriving; now: number; onChanged: () => void }) {
  const busy = signal(false);
  const fresh = () => props.now - props.file.heard_at_ms < 3 * 60_000;
  const run = (what: () => Promise<unknown>) => async () => {
    if (busy()) return;
    busy.set(true);
    await what().catch(() => {});
    busy.set(false);
    props.onChanged();
  };
  const size = () => (isWide() ? "sm" : "md");
  return (
    <View testID={`lost-${props.file.id}`} class="min-h-11 flex-row items-center gap-3 py-2">
      <View class="flex-1 gap-0.5">
        <Text class="text-body text-foreground truncate max-wide:text-input">{props.file.name}</Text>
        <Meta>{fresh() ? "Being recorded on another page." : "Its page was closed while it was recording. Keep what was said, or remove it. Left alone, it is kept."}</Meta>
      </View>
      <If when={!fresh()}>
        <If when={props.file.at > 0}>
          <Button testID={`lost-keep-${props.file.id}`} action="keep-recording" about={props.file.name} size={size()} label="Keep it" accessibilityLabel={`Keep ${props.file.name}`} disabled={busy()} onPress={run(() => keepRecording(props.id, props.file.id))} />
        </If>
        <Button testID={`lost-drop-${props.file.id}`} action="drop-recording" about={props.file.name} variant="ghost" size={size()} label="Remove" accessibilityLabel={`Remove ${props.file.name}`} disabled={busy()} onPress={run(() => dropUpload(props.id, props.file.id))} />
      </If>
    </View>
  );
}
