// The one button that adds something to an idea (IDEA-042): a recording, notes, a file or a side thought.
// What an idea does not have yet takes no room on its page, so this is where each of them starts.

import { platform, Text, untracked, View } from "nsh";
import { Menu, MenuItem } from "nsh/base";
import { Icon, Offer } from "../components";
import { listFiles, uploadsOf } from "../ideaFiles";
import { askRecorder, canRecord, startRecording } from "../recorder";
import { pickFiles } from "../uploads";
import { takesRecordings } from "./Recordings";

const POPUP = "min-w-60 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]";
const ITEM = "h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent max-wide:h-11";

export function AddTo(props: { id: string; onNotes?: () => void; onAside?: () => void; onFile?: () => void }) {
  void askRecorder();
  const files = () => platform.idiom !== "terminal";
  const { unpicked, reader } = uploadsOf(props.id);
  // Whether recordings can be read is asked with the files, which are not on the screen everywhere.
  if (untracked(reader) === null) void listFiles(props.id).then((found) => reader.set(found.reader), () => {});
  const pick = async (talk: boolean) => {
    unpicked.set("");
    props.onFile?.();
    try {
      await uploadsOf(props.id).add(await pickFiles(), talk);
    } catch {
      unpicked.set("Adding files is not available here.");
    }
  };
  const record = () => {
    props.onFile?.();
    void startRecording(props.id);
  };
  const upload = () => void pick(true);
  const file = () => void pick(false);
  const notes = () => props.onNotes?.();
  const aside = () => props.onAside?.();
  return (
    <>
      <If when={canRecord(props.id)}>
        <Offer action="record" run={record} />
      </If>
      <If when={takesRecordings(props.id)}>
        <Offer action="upload-talk" run={upload} />
      </If>
      <If when={!!props.onNotes}>
        <Offer action="paste-talk" run={notes} />
      </If>
      <If when={files()}>
        <Offer action="add-file" run={file} />
      </If>
      <If when={!!props.onAside}>
        <Offer action="start-detour" run={aside} />
      </If>
      <Menu
        placement="bottom"
        align="end"
        offset={6}
        popupClass={POPUP}
        backdropClass="bg-scrim"
        trigger={
          <View testID="idea-add" accessibilityLabel="Add to this idea" class="h-7 flex-row items-center gap-1.5 rounded-sm bg-raised px-2.5 hover:bg-accent max-wide:h-11 max-wide:px-3">
            <Icon name="plus" tone="foreground" />
            <Text class="text-meta font-medium text-foreground max-wide:text-body">Add</Text>
          </View>
        }
      >
        <If when={canRecord(props.id)}>
          <MenuItem testID="record" class={ITEM} onSelect={record}>
            <Text>Record</Text>
          </MenuItem>
        </If>
        <If when={takesRecordings(props.id)}>
          <MenuItem testID="talk-upload" class={ITEM} onSelect={upload}>
            <Text>Upload a recording</Text>
          </MenuItem>
        </If>
        <If when={!!props.onNotes}>
          <MenuItem testID="talk-paste" class={ITEM} onSelect={notes}>
            <Text>Paste notes or a transcript</Text>
          </MenuItem>
        </If>
        <If when={files()}>
          <MenuItem testID="file-add" class={ITEM} onSelect={file}>
            <Text>Add a file or photo</Text>
          </MenuItem>
        </If>
        <If when={!!props.onAside}>
          <MenuItem testID="detour-start" class={ITEM} onSelect={aside}>
            <Text>Start a side thought</Text>
          </MenuItem>
        </If>
      </Menu>
    </>
  );
}
