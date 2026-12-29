// The Talk button (standard §7, IDEA-019) and what happens after it: press, talk, press Done, and what was
// said goes to Teumi as if it had been typed. It is there where the hub turns recordings into text.

import { cleanup, platform, signal, Text, untracked, View } from "nsh";
import { offer } from "../actions";
import { Button, isWide, Meta } from "../components";
import { Trail } from "../components/Status";
import { fileFailure, listFiles, readSoFar, uploadsOf, whyNot } from "../ideaFiles";
import { askRecorder, canRecord, recording, startRecording, stopRecording } from "../recorder";
import { follow, landing, letGo, readAgain } from "../talking";

/** Whether somebody is talking to this idea now. */
const talking = (id: string) => recording()?.idea === id && !!recording()?.talk && recording()?.state === "on";
/** Whether somebody can: this browser records, the hub writes it down, and nothing said before is still on its way. */
const canTalk = (id: string) => platform.idiom !== "terminal" && uploadsOf(id).reader() === true && canRecord(id) && !landing(id);

export function TalkButton(props: { id: string; class?: string }) {
  void askRecorder();
  const { reader } = uploadsOf(props.id);
  if (untracked(reader) === null) void listFiles(props.id).then((found) => reader.set(found.reader), () => {});
  const start = () => void startRecording(props.id, true);
  offer({ id: "talk", off: () => !canTalk(props.id), run: start });
  const size = () => (isWide() ? "sm" : "md");
  return (
    <>
      <If when={canTalk(props.id)}>
        <Button testID="talk" action="talk" size={size()} class={props.class} label="Talk" accessibilityLabel="Talk to Teumi" onPress={start} />
      </If>
      <If when={talking(props.id)}>
        <Button testID="talk-done" action="stop-recording" size={size()} variant="primary" class={props.class} label="Done" accessibilityLabel="Done talking" onPress={stopRecording} />
      </If>
    </>
  );
}

/** What was said, until its words are there. It stays in sight wherever a person is in the idea. */
export function Landing(props: { id: string; onSaid: (talk: string) => void }) {
  cleanup(follow(props.id, (talk) => props.onSaid(talk)));
  const note = signal("");
  const busy = signal(false);
  const read = () => landing(props.id)?.read;
  const stopped = () => read()?.state === "failed";
  const again = async () => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    await readAgain(props.id).catch((error) => note.set(fileFailure(error)));
    busy.set(false);
  };
  const says = () => note() || (stopped() ? whyNot(read()!) : read() && read()!.done_ms > 0 ? readSoFar(read()!) : "Writing down what you said…");
  return (
    <If when={!!landing(props.id)}>
      <View testID="landing" class="flex-row flex-wrap items-center gap-3 border-b border-border px-4 py-2 wide:px-6">
        <View class="min-w-40 flex-1 gap-0.5">
          <Text testID="landing-says" class="text-body text-foreground max-wide:text-input">
            {says()}
          </Text>
          <Meta>{stopped() ? "The recording is kept, under Files." : "Then Teumi gets it, as if you had typed it."}</Meta>
        </View>
        <If when={!stopped() && !note()}>
          <Trail />
        </If>
        <If when={stopped() || !!note()}>
          <Button testID="landing-again" action="read-again" size={isWide() ? "sm" : "md"} label="Try again" disabled={busy()} onPress={() => void again()} />
        </If>
        <Button testID="landing-drop" action="keep-to-myself" variant="ghost" size={isWide() ? "sm" : "md"} label={stopped() ? "Leave it" : "Don't send it"} onPress={() => letGo(props.id)} />
      </View>
    </If>
  );
}
