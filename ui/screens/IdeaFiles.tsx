// The files on an idea's page (standard §7): a voice memo plays where it is, a photo shows small, and
// anything opens in the browser. Files are added with the button, or dropped on the section. A deleted
// one goes under "Recently deleted" at the foot, and comes back from there.

import { AudioPlayer, cleanup, effect, Image, openUrl, platform, signal, Text, untracked, View } from "nsh";
import { Slider } from "nsh/base";
import { Button, isWide, Meta, Note, SectionLabel } from "../components";
import { about, clock, fileFailure, type IdeaFile, isRecording, kindOf, listFiles, readTalk, sendingText, soFar, teumiReads, thumbnail, type Upload, uploadsOf } from "../ideaFiles";
import { ago, GIVEN_MAX, whoOf } from "../ideas";
import { hearing, stopHearing } from "../moments";
import { recording, unsaved } from "../recorder";
import { deleteFile, deleteFileForGood, type Gone, restoreFile, trashFailure } from "../trash";
import { type Arriving, dropUpload, pickFiles } from "../uploads";
import { LostRecording, RecordButton, RecordNote } from "./Recorder";
import { Trash } from "./Trash";

const POLL_MS = 5000;
const ROW = "min-h-11 flex-row items-center gap-3 py-2";

const WHAT = "A voice memo, a PDF or a photo, up to 500 MB.";
const hint = () => (platform.idiom === "terminal" ? `${WHAT} Add one in Laelaps in your browser.` : platform.desktop ? `${WHAT} Drop it here, or press Add a file.` : WHAT);

/** A sound that plays here: play, pause, and a line to drag anywhere in it. */
function Player(props: { file: IdeaFile }) {
  const playing = signal(false);
  const where = signal(0);
  const length = signal(0);
  const note = signal("");
  let player: AudioPlayer | null = null;
  let dragging = false;
  const stop = () => {
    player?.dispose();
    player = null;
    playing.set(false);
  };
  cleanup(stop);
  // One voice at a time, and none while the microphone listens.
  effect(() => {
    if ((hearing()?.state !== "loading" && !recording()) || !untracked(playing)) return;
    player?.pause();
    playing.set(false);
  });
  const failed = () => {
    stop();
    note.set("This can't be played here. Open it instead.");
  };
  const start = () => {
    if (player) return player;
    // A fresh link each time: the last one may have run out.
    const made = new AudioPlayer(props.file.url);
    made.on("load", ({ duration }) => void (Number.isFinite(duration) && length.set(duration)));
    made.on("progress", ({ currentTime }) => void (!dragging && where.set(currentTime)));
    made.on("end", () => {
      playing.set(false);
      where.set(0);
      made.seek(0);
    });
    made.on("error", failed);
    player = made;
    return made;
  };
  const press = async () => {
    note.set("");
    if (playing()) {
      player?.pause();
      return playing.set(false);
    }
    playing.set(true);
    stopHearing();
    try {
      await start().play();
    } catch {
      failed();
    }
  };
  const moved = (value: unknown) => (typeof value === "number" ? value : 0);
  return (
    <View class="gap-1">
      <View class="flex-row items-center gap-3">
        <Button testID={`file-play-${props.file.id}`} action="play-file" about={props.file.name} size={isWide() ? "sm" : "md"} label={playing() ? "Pause" : "Play"} accessibilityLabel={`${playing() ? "Pause" : "Play"} ${props.file.name}`} disabled={!!recording()} onPress={() => void press()} />
        <If when={length() > 0}>
          <Slider
            testID={`file-seek-${props.file.id}`}
            accessibilityLabel={`Where in ${props.file.name}`}
            class="flex-1"
            trackClass="h-8 justify-center"
            indicatorClass="h-1 rounded-full bg-border"
            rangeClass="rounded-full bg-foreground"
            thumbClass="size-3.5 rounded-full bg-foreground"
            min={0}
            max={length()}
            step={1}
            value={where()}
            onChange={(e: { value: unknown }) => {
              dragging = true;
              where.set(moved(e.value));
            }}
            onChangeEnd={(e: { value: unknown }) => {
              dragging = false;
              player?.seek(moved(e.value));
            }}
          />
          <Meta testID={`file-clock-${props.file.id}`} class="tabular-nums">{`${clock(where())} / ${clock(length())}`}</Meta>
        </If>
      </View>
      <If when={note()}>
        <Meta testID={`file-note-${props.file.id}`}>{note()}</Meta>
      </If>
    </View>
  );
}

function FileRow(props: { file: IdeaFile; onAsk?: () => void; onText?: () => void; onDelete: () => void }) {
  const drawn = signal(true);
  const size = () => (isWide() ? "sm" : "md");
  const buttons = () => (
    <>
      <If when={!!props.onAsk && teumiReads(props.file)}>
        <Button testID={`file-ask-${props.file.id}`} action="ask-about-file" about={props.file.name} variant="ghost" size={size()} label="Ask Teumi" accessibilityLabel={`Ask Teumi about ${props.file.name}`} onPress={() => props.onAsk?.()} />
      </If>
      <If when={!!props.onText && isRecording(props.file.mime_type) && !props.file.reading}>
        <Button testID={`file-text-${props.file.id}`} action="file-text" about={props.file.name} variant="ghost" size={size()} label="Get its text" accessibilityLabel={`Get the text of ${props.file.name}`} onPress={() => props.onText?.()} />
      </If>
      <Button testID={`file-open-${props.file.id}`} action="open-file" about={props.file.name} variant="ghost" size={size()} label="Open" accessibilityLabel={`Open ${props.file.name}`} onPress={() => void openUrl(props.file.url).catch(() => {})} />
      <Button testID={`file-delete-${props.file.id}`} action="delete-file" about={props.file.name} variant="ghost" size={size()} label="Delete" accessibilityLabel={`Delete ${props.file.name}`} onPress={props.onDelete} />
    </>
  );
  const small = () => platform.idiom !== "terminal" && drawn() && thumbnail(props.file);
  return (
    <View testID={`file-${props.file.id}`} class="gap-1">
      <View class={ROW}>
        <If when={small()}>
          <Image src={props.file.url} class="size-10 rounded-sm bg-card object-cover" onError={() => drawn.set(false)} />
        </If>
        <View class="flex-1 gap-0.5">
          <Text class="text-body font-medium text-foreground truncate max-wide:text-input">{props.file.name}</Text>
          <Text class="text-meta text-muted-foreground truncate">{`${about(props.file)} · added by ${whoOf(props.file.by)}, ${ago(props.file.created_at_ms)}`}</Text>
        </View>
        <If when={isWide()}>{buttons()}</If>
      </View>
      <If when={!isWide()}>
        <View class="flex-row justify-end gap-2">{buttons()}</View>
      </If>
      <If when={/^image\/hei[cf]$/.test(props.file.mime_type)}>
        <Meta>Teumi can't open this kind of photo. Add it as a JPEG to ask about it.</Meta>
      </If>
      <If when={kindOf(props.file.mime_type) === "sound" && platform.idiom !== "terminal"}>
        <Player file={props.file} />
      </If>
    </View>
  );
}

export function Sending(props: { upload: Upload; again: boolean; onAgain: () => void; onDrop: () => void }) {
  return (
    <View testID={`sending-${props.upload.picked.name}`} class={ROW}>
      <View class="flex-1 gap-0.5">
        <Text class="text-body text-foreground truncate max-wide:text-input">{props.upload.picked.name}</Text>
        <Text class={`text-meta tabular-nums ${props.upload.error ? "text-destructive" : "text-muted-foreground"}`}>{sendingText(props.upload)}</Text>
      </View>
      <If when={props.again}>
        <Button testID={`again-${props.upload.picked.name}`} action="send-again" about={props.upload.picked.name} size={isWide() ? "sm" : "md"} label="Try again" onPress={props.onAgain} />
      </If>
      <If when={!!props.upload.error || !!props.upload.progress}>
        <Button testID={`drop-${props.upload.picked.name}`} action="stop-sending" about={props.upload.picked.name} variant="ghost" size={isWide() ? "sm" : "md"} label="Remove" onPress={props.onDrop} />
      </If>
    </View>
  );
}

/** A file of this person's that stopped half way, or is on its way from another page or device. */
function Stopped(props: { file: Arriving; now: number; onDrop: () => void }) {
  const fresh = () => props.now - props.file.heard_at_ms < 3 * 60_000;
  const far = () => soFar(props.file.at, props.file.size ?? 0);
  return (
    <View testID={`arriving-${props.file.id}`} class={ROW}>
      <View class="flex-1 gap-0.5">
        <Text class="text-body text-foreground truncate max-wide:text-input">{props.file.name}</Text>
        <Text class="text-meta text-muted-foreground tabular-nums">{fresh() ? `On its way from another page: ${far()}` : `It stopped at ${far()}. Add the same file again and it goes on from there.`}</Text>
      </View>
      <If when={!fresh()}>
        <Button testID={`arriving-drop-${props.file.id}`} action="stop-sending" about={props.file.name} variant="ghost" size={isWide() ? "sm" : "md"} label="Remove" accessibilityLabel={`Remove ${props.file.name}`} onPress={props.onDrop} />
      </If>
    </View>
  );
}

export function IdeaFiles(props: { id: string; onAsk?: (file: IdeaFile) => void; onPull?: (files: string[]) => void }) {
  const sending = uploadsOf(props.id);
  const { files, reader } = sending;
  const gone = signal<Gone[]>([]);
  const arriving = signal<Arriving[]>([]);
  /** What says how long ago something was heard of goes on with this. */
  const now = signal(Date.now());
  const over = signal(false);
  const note = signal("");
  let alive = true;
  const read = async () => {
    now.set(Date.now());
    try {
      const found = await listFiles(props.id);
      if (!alive) return;
      // The same list again draws nothing anew: what plays goes on playing.
      if (JSON.stringify(found.files) !== JSON.stringify(untracked(files))) files.set(found.files);
      reader.set(found.reader);
      if (JSON.stringify(found.arriving) !== JSON.stringify(untracked(arriving))) arriving.set(found.arriving);
      if (JSON.stringify(found.deleted) !== JSON.stringify(untracked(gone))) gone.set(found.deleted);
    } catch {
      // What was read stays; the page itself says when the hub is out of reach.
    }
  };
  sending.onAdded((file) => {
    if (!alive) return;
    const all = untracked(files) ?? [];
    files.set(all.some((f) => f.id === file.id) ? all.map((f) => (f.id === file.id ? file : f)) : [file, ...all]);
  });
  void read();
  const timer = setInterval(() => void read(), POLL_MS);
  cleanup(() => {
    alive = false;
    clearInterval(timer);
  });
  const remove = async (file: IdeaFile) => {
    note.set("");
    try {
      await deleteFile(props.id, file.id);
      note.set(`${file.name} is deleted. You can bring it back for 30 days, under Recently deleted.`);
    } catch (error) {
      note.set(trashFailure(error));
    }
    await read();
  };
  const text = async (file: IdeaFile) => {
    note.set("");
    try {
      await readTalk(props.id, file.id);
      note.set(`${file.name} is being turned into text. It will be under Talks.`);
    } catch (error) {
      note.set(fileFailure(error));
    }
    await read();
  };
  const pick = async () => {
    note.set("");
    try {
      await sending.add(await pickFiles());
    } catch {
      note.set("Adding files is not available here.");
    }
  };
  /** What Teumi can open, the newest first. */
  const readable = () => (files() ?? []).filter((f) => teumiReads(f));
  /** The recordings that go up for their words are shown with the talks (Recordings.tsx). */
  const list = () => sending.list().filter((u) => !u.talk);
  /** Those that this page is not sending itself. A recording has no size yet. */
  const unknown = () => arriving().filter((a) => !files()?.some((f) => f.id === a.id));
  const lost = () => unknown().filter((a) => a.size === null && recording()?.idea !== props.id && unsaved()?.idea !== props.id);
  const elsewhere = () => unknown().filter((a) => a.size !== null && !sending.list().some((u) => u.id === a.id || (!u.id && u.picked.name === a.name)));
  return (
    <View
      testID="idea-files"
      class={`gap-1 border-t border-border pt-5 ${over() ? "bg-raised" : ""}`}
      onFileDragEnter={() => over.set(true)}
      onFileDragLeave={() => over.set(false)}
      onFileDrop={(e) => {
        over.set(false);
        if (e.files.length > 0) void sending.add(e.files);
        else if (e.uris.length > 0) note.set("Use Add a file for that here.");
      }}
    >
      <View class="flex-row items-center gap-2">
        <SectionLabel class="flex-1">Files</SectionLabel>
        <If when={platform.idiom !== "terminal"}>
          <RecordButton id={props.id} />
          <Button testID="file-add" action="add-file" size={isWide() ? "sm" : "md"} icon="plus" label="Add a file" onPress={() => void pick()} />
        </If>
      </View>
      <If when={note()}>
        <Meta testID="files-note">{note()}</Meta>
      </If>
      <RecordNote id={props.id} />
      <If when={!!props.onPull && readable().length > 0}>
        <Button testID="files-pull" action="pull-out" size={isWide() ? "sm" : "md"} class="my-1 self-start" label={readable().length > GIVEN_MAX ? `Pull out what matters from the newest ${GIVEN_MAX}` : "Pull out what matters"} onPress={() => props.onPull!(readable().slice(0, GIVEN_MAX).map((f) => f.id))} />
      </If>
      <If when={files()?.length === 0 && list().length === 0 && arriving().length === 0}>
        <Note class="py-2">{hint()}</Note>
      </If>
      <If when={reader() === false && !!files()?.some((f) => isRecording(f.mime_type))}>
        <Meta testID="files-no-reader">Recordings can't be turned into text yet. Until then, you can paste the text of one under Talks.</Meta>
      </If>
      <Each of={list()} key={(u) => u.key}>
        {(u) => <Sending upload={u()} again={sending.again(u())} onAgain={() => void sending.retry(u())} onDrop={() => void sending.remove(u())} />}
      </Each>
      <Each of={lost()} key={(a) => a.id}>
        {(a) => <LostRecording id={props.id} file={a()} now={now()} onChanged={() => void read()} />}
      </Each>
      <Each of={elsewhere()} key={(a) => a.id}>
        {(a) => <Stopped file={a()} now={now()} onDrop={() => void dropUpload(props.id, a().id).catch(() => {}).then(read)} />}
      </Each>
      <Each of={files() ?? []} key={(f) => f.id}>
        {(f) => <FileRow file={f()} onAsk={props.onAsk && (() => props.onAsk!(f()))} onText={reader() ? () => void text(f()) : undefined} onDelete={() => void remove(f())} />}
      </Each>
      <Trash what="file" gone={gone()} onRestore={(file) => restoreFile(props.id, file)} onDelete={(file) => deleteFileForGood(props.id, file)} onChanged={read} />
    </View>
  );
}
