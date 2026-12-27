// Recording a talk on an idea's page (IDEA-018): the button that starts it, and the bar at the top of the
// page while it goes on, which stays in sight wherever a person is in the idea.

import { cleanup, signal, Text, View } from "nsh";
import { Button, isWide, Meta } from "../components";
import { clock } from "../ideaFiles";
import { askRecorder, downloadUnsaved, dropUnsaved, keepRecording, recorderHidden, recorderNote, recorderShown, recording, records, saveAgain, startRecording, unsaved, stopRecording } from "../recorder";
import { type Arriving, dropUpload } from "../uploads";

/** Whether this page is recording for the idea. */
const here = (id: string) => recording()?.idea === id;

export function RecordButton(props: { id: string }) {
  void askRecorder();
  return (
    <If when={!!records() && !recording() && unsaved()?.idea !== props.id}>
      <Button testID="record" action="record" size={isWide() ? "sm" : "md"} label="Record" accessibilityLabel="Record a talk" onPress={() => void startRecording(props.id)} />
    </If>
  );
}

/** What went wrong with the last recording, if anything did. */
export function RecordNote(props: { id: string }) {
  const text = () => (unsaved()?.idea === props.id ? unsaved()!.text : recorderNote().idea === props.id ? recorderNote().text : "");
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
    return "Saved as you talk. Keep this page open.";
  };
  return (
    <If when={here(props.id)}>
      <View testID="record-bar" class="flex-row items-center gap-3 border-b border-border bg-raised px-4 py-3">
        <View class={`size-2.5 rounded-full ${now().state === "on" ? "bg-destructive" : "bg-border"}`} />
        <View class="flex-1 gap-0.5">
          <View class="flex-row items-center gap-3">
            <Text testID="record-clock" class="text-body font-medium text-foreground tabular-nums max-wide:text-input">{`Recording ${clock(now().seconds)}`}</Text>
            <If when={now().state === "on" && now().level !== null}>
              <Level level={now().level ?? 0} />
            </If>
          </View>
          <Meta testID="record-says">{says()}</Meta>
        </View>
        <If when={now().state === "on"}>
          <Button testID="record-stop" action="stop-recording" variant="primary" size={isWide() ? "sm" : "md"} label="Stop" accessibilityLabel="Stop recording" onPress={stopRecording} />
        </If>
      </View>
    </If>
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
