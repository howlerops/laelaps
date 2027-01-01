// The sketches of an idea (IDEA-026, IDEA-027): web pages Teumi built when somebody said "show me". One
// opens on an address of its own, in the browser and never in the app: for whoever is signed in with a
// press (IDEA-043), and for anybody who has its link while that is on. The link shows the version somebody
// put on it, whatever Teumi builds after that (IDEA-045).

import { Clipboard, signal, Text, View } from "nsh";
import { Button, isWide, Meta, SectionLabel, toast } from "../components";
import { ago, ideaFailure, linkSketch, openSketch, type Sketch, unlinkSketch, whoOf } from "../ideas";

export function Sketches(props: { idea: string; sketches: Sketch[]; onShow: () => void; onChanged: () => void; onDelete: (sketch: Sketch) => void }) {
  return (
    <If when={props.sketches.length > 0}>
    <View testID="idea-sketches" class="gap-3 border-t border-border pt-5">
      <View class="flex-row items-center gap-2">
        <SectionLabel class="flex-1">{`Sketches · ${props.sketches.length}`}</SectionLabel>
        <Button testID="sketch-show" action="show-me" size={isWide() ? "sm" : "md"} label="Show me another" onPress={props.onShow} />
      </View>
      <Each of={props.sketches} key={(s) => s.id}>
        {(sketch) => <Row idea={props.idea} sketch={sketch()} onChanged={props.onChanged} onDelete={() => props.onDelete(sketch())} />}
      </Each>
    </View>
    </If>
  );
}

function Row(props: { idea: string; sketch: Sketch; onChanged: () => void; onDelete: () => void }) {
  const size = () => (isWide() ? "sm" : "md");
  const busy = signal(false);
  const note = signal("");
  const earlier = signal(false);
  const link = () => props.sketch.link;
  const older = () => props.sketch.versions.slice(1);
  /** The version on the link, or 0. */
  const shared = () => (link() ? (link()!.version ?? props.sketch.version) : 0);
  const behind = () => shared() > 0 && shared() !== props.sketch.version;
  /** Puts `version` on the link, or with 0 turns it off. */
  const share = async (version: number) => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    try {
      const was = shared();
      await (version ? linkSketch(props.idea, props.sketch.id, version) : unlinkSketch(props.idea, props.sketch.id));
      props.onChanged();
      toast(!version ? "Its link is off" : was ? `Its link shows version ${version} now` : "Its link is on");
    } catch (error) {
      note.set(ideaFailure(error).replace(" Your words are kept on this device.", " Try again in a moment."));
    }
    busy.set(false);
  };
  const open = async (version?: number) => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    note.set(await openSketch(props.idea, props.sketch.id, version));
    busy.set(false);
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
        {!link()
          ? "Only people signed in to this Laelaps can open it."
          : behind()
            ? `Its link still shows version ${shared()}. Only people signed in here can open version ${props.sketch.version}.`
            : `Anyone with its link can open version ${shared()}, on any phone or computer. What Teumi builds next isn't on the link until you put it there.`}
      </Text>
      <View class="flex-row flex-wrap items-center gap-2">
        <Button testID={`sketch-open-${props.sketch.id}`} action="open-sketch" about={props.sketch.title} variant="primary" size={size()} label="Open" disabled={busy()} onPress={() => void open()} />
        <If when={!link()}>
          <Button testID={`sketch-on-${props.sketch.id}`} action="sketch-link-on" about={props.sketch.title} size={size()} label="Share with a link" disabled={busy()} onPress={() => void share(props.sketch.version)} />
        </If>
        <If when={behind()}>
          <Button testID={`sketch-update-${props.sketch.id}`} action="sketch-link-version" about={`version ${props.sketch.version} of ${props.sketch.title}`} size={size()} label={`Show version ${props.sketch.version} on the link`} disabled={busy()} onPress={() => void share(props.sketch.version)} />
        </If>
        <If when={!!link()}>
          <Button testID={`sketch-copy-${props.sketch.id}`} action="copy-sketch-link" about={props.sketch.title} size={size()} label="Copy link" onPress={() => void copy()} />
          <Button testID={`sketch-off-${props.sketch.id}`} action="sketch-link-off" about={props.sketch.title} size={size()} label="Turn off the link" disabled={busy()} onPress={() => void share(0)} />
        </If>
        <If when={older().length > 0}>
          <Button testID={`sketch-earlier-${props.sketch.id}`} action="older-sketches" about={props.sketch.title} variant="ghost" size={size()} label={earlier() ? "Hide earlier versions" : "Earlier versions"} onPress={() => earlier.set(!earlier())} />
        </If>
        <Button testID={`sketch-delete-${props.sketch.id}`} action="delete-sketch" about={props.sketch.title} variant="ghost" size={size()} label="Delete" onPress={props.onDelete} />
      </View>
      <If when={earlier()}>
        <Each of={older()} key={(v) => String(v.number)}>
          {(version) => (
            <View class="flex-row items-center gap-2">
              <Meta class="flex-1">{`Version ${version().number} · ${ago(version().created_at_ms)}${shared() === version().number ? " · on the link" : ""}`}</Meta>
              <If when={shared() > 0 && shared() !== version().number}>
                <Button testID={`sketch-update-${props.sketch.id}-${version().number}`} action="sketch-link-version" about={`version ${version().number} of ${props.sketch.title}`} variant="ghost" size={size()} label="Show on the link" disabled={busy()} onPress={() => void share(version().number)} />
              </If>
              <Button testID={`sketch-open-${props.sketch.id}-${version().number}`} action="open-sketch" about={`${props.sketch.title}, version ${version().number}`} size={size()} label="Open" disabled={busy()} onPress={() => void open(version().number)} />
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
