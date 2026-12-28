// The sketches of an idea (IDEA-026, IDEA-027): web pages Teumi built when somebody said "show me". One
// opens on an address of its own, in the browser and never in the app, while its link is on.

import { Clipboard, openUrl, signal, Text, View } from "nsh";
import { Button, isWide, Meta, Note, SectionLabel, toast } from "../components";
import { ago, ideaFailure, linkSketch, type Sketch, whoOf } from "../ideas";

export function Sketches(props: { idea: string; sketches: Sketch[]; onShow: () => void; onChanged: () => void; onDelete: (sketch: Sketch) => void }) {
  return (
    <View testID="idea-sketches" class="gap-3 border-t border-border pt-5">
      <View class="flex-row items-center gap-2">
        <SectionLabel class="flex-1">{props.sketches.length > 0 ? `Sketches · ${props.sketches.length}` : "Sketches"}</SectionLabel>
        <If when={props.sketches.length > 0}>
          <Button testID="sketch-show" action="show-me" size={isWide() ? "sm" : "md"} label="Show me" onPress={props.onShow} />
        </If>
      </View>
      <If when={props.sketches.length === 0}>
        <Note>Teumi builds a web page you can click through, from what is here. Tell it what you'd like to see, or leave that to it.</Note>
        <Button testID="sketch-show" action="show-me" size={isWide() ? "sm" : "md"} class="self-start" label="Draft it for me" onPress={props.onShow} />
      </If>
      <Each of={props.sketches} key={(s) => s.id}>
        {(sketch) => <Row idea={props.idea} sketch={sketch()} onChanged={props.onChanged} onDelete={() => props.onDelete(sketch())} />}
      </Each>
    </View>
  );
}

function Row(props: { idea: string; sketch: Sketch; onChanged: () => void; onDelete: () => void }) {
  const size = () => (isWide() ? "sm" : "md");
  const busy = signal(false);
  const note = signal("");
  const earlier = signal(false);
  const link = () => props.sketch.link;
  const older = () => props.sketch.versions.slice(1);
  const turn = async (on: boolean) => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    try {
      await linkSketch(props.idea, props.sketch.id, on);
      props.onChanged();
      toast(on ? "Its link is on" : "Its link is off");
    } catch (error) {
      note.set(ideaFailure(error).replace(" Your words are kept on this device.", " Try again in a moment."));
    }
    busy.set(false);
  };
  const open = (url: string | null | undefined) => {
    if (url) void openUrl(url).catch(() => note.set("Couldn't open it. Copy its link instead."));
  };
  const copy = async () => {
    try {
      await Clipboard.writeText(link()?.url ?? "");
      toast("Copied");
    } catch {
      note.set("Couldn't copy it. Open it, and copy its address there.");
    }
  };
  return (
    <View testID={`sketch-${props.sketch.id}`} class="gap-2 rounded-md bg-card p-4">
      <View class="gap-0.5">
        <Text class="text-body font-medium text-foreground max-wide:text-input">{props.sketch.title}</Text>
        <Meta>{`Version ${props.sketch.version} · by ${whoOf(props.sketch.by)}, ${ago(props.sketch.updated_at_ms)}`}</Meta>
      </View>
      <Text testID={`sketch-state-${props.sketch.id}`} class="text-row leading-[1.45] text-muted-foreground">
        {link() ? "Anyone with its link can open the newest version, on any phone or computer." : "Turn on its link to open it, here or on a phone."}
      </Text>
      <View class="flex-row flex-wrap items-center gap-2">
        <If when={!link()}>
          <Button testID={`sketch-on-${props.sketch.id}`} action="sketch-link-on" about={props.sketch.title} variant="primary" size={size()} label="Turn on its link" disabled={busy()} onPress={() => void turn(true)} />
        </If>
        <If when={!!link()}>
          <Button testID={`sketch-open-${props.sketch.id}`} action="open-sketch" about={props.sketch.title} variant="primary" size={size()} label="Open" onPress={() => open(link()?.url)} />
          <Button testID={`sketch-copy-${props.sketch.id}`} action="copy-sketch-link" about={props.sketch.title} size={size()} label="Copy link" onPress={() => void copy()} />
          <Button testID={`sketch-off-${props.sketch.id}`} action="sketch-link-off" about={props.sketch.title} size={size()} label="Turn off" disabled={busy()} onPress={() => void turn(false)} />
        </If>
        <If when={!!link() && older().length > 0}>
          <Button testID={`sketch-earlier-${props.sketch.id}`} action="older-sketches" about={props.sketch.title} variant="ghost" size={size()} label={earlier() ? "Hide earlier versions" : "Earlier versions"} onPress={() => earlier.set(!earlier())} />
        </If>
        <Button testID={`sketch-delete-${props.sketch.id}`} action="delete-sketch" about={props.sketch.title} variant="ghost" size={size()} label="Delete" onPress={props.onDelete} />
      </View>
      <If when={!!link() && earlier()}>
        <Each of={older()} key={(v) => String(v.number)}>
          {(version) => (
            <View class="flex-row items-center gap-2">
              <Meta class="flex-1">{`Version ${version().number} · ${ago(version().created_at_ms)}`}</Meta>
              <Button testID={`sketch-open-${props.sketch.id}-${version().number}`} action="open-sketch" about={`${props.sketch.title}, version ${version().number}`} size={size()} label="Open" onPress={() => open(version().url)} />
            </View>
          )}
        </Each>
      </If>
      <If when={note()}>
        <Meta testID={`sketch-note-${props.sketch.id}`}>{note()}</Meta>
      </If>
    </View>
  );
}
