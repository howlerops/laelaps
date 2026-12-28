// The recordings of an idea that are becoming talks (TALK-003), at the top of its talks: how far each one
// is read, why one stopped, and Try again. The files themselves are listed by IdeaFiles.tsx, which reads
// them every few seconds; a recording whose text is there is a talk like any other.

import { platform, signal, Text, View } from "nsh";
import { Button, isWide } from "../components";
import { fileFailure, type IdeaFile, readSoFar, readTalk, uploadsOf, whyNot } from "../ideaFiles";
import { pickFiles } from "../uploads";
import { Sending } from "./IdeaFiles";

/** Where the hub can read recordings, and there is something to pick one with. */
export const takesRecordings = (id: string) => uploadsOf(id).reader() === true && platform.idiom !== "terminal";

export function UploadTalk(props: { id: string }) {
  const pick = async () => {
    try {
      await uploadsOf(props.id).add(await pickFiles(), true);
    } catch {
      // Nothing was picked.
    }
  };
  return (
    <If when={takesRecordings(props.id)}>
      <Button testID="talk-upload" action="upload-talk" size={isWide() ? "sm" : "md"} icon="plus" label="Upload a talk" onPress={() => void pick()} />
    </If>
  );
}

function Recording(props: { idea: string; file: IdeaFile }) {
  const busy = signal(false);
  const note = signal("");
  const reading = () => props.file.reading!;
  const stopped = () => reading().state === "failed";
  const again = async () => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    try {
      const now = await readTalk(props.idea, props.file.id);
      const { files } = uploadsOf(props.idea);
      files.set((files() ?? []).map((f) => (f.id === now.id ? now : f)));
    } catch (error) {
      note.set(fileFailure(error));
    }
    busy.set(false);
  };
  return (
    <View testID={`recording-${props.file.id}`} class="min-h-11 flex-row items-center gap-3 py-2">
      <View class="flex-1 gap-0.5">
        <Text class="text-body font-medium text-foreground truncate max-wide:text-input">{props.file.name}</Text>
        <Text testID={`recording-says-${props.file.id}`} class={`text-meta tabular-nums ${stopped() || note() ? "text-destructive" : "text-muted-foreground"}`}>
          {note() || (stopped() ? whyNot(reading()) : readSoFar(reading()))}
        </Text>
      </View>
      <If when={stopped()}>
        <Button testID={`recording-again-${props.file.id}`} action="read-again" about={props.file.name} size={isWide() ? "sm" : "md"} label="Try again" accessibilityLabel={`Try to read ${props.file.name} again`} disabled={busy()} onPress={() => void again()} />
      </If>
    </View>
  );
}

export const recordings = (id: string) => (uploadsOf(id).files() ?? []).filter((f) => f.reading && f.reading.state !== "done");

export function Recordings(props: { id: string }) {
  const sending = uploadsOf(props.id);
  return (
    <>
      <Each of={sending.list().filter((u) => u.talk)} key={(u) => u.key}>
        {(u) => <Sending upload={u()} again={sending.again(u())} onAgain={() => void sending.retry(u())} onDrop={() => void sending.remove(u())} />}
      </Each>
      <Each of={recordings(props.id)} key={(f) => f.id}>
        {(f) => <Recording idea={props.id} file={f()} />}
      </Each>
    </>
  );
}
