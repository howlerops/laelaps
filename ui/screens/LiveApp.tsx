// An app on the internet (APP-004), in the card of the app a task built: "Put it live", then its address,
// Undo and the way off. Each of them asks first, in a sentence that says what it does and what it can't.

import { cleanup, Clipboard, effect, openUrl, signal, Text, View } from "nsh";
import { type AppView, isThere, type LiveApp as Live, liveFailure, putLive, takeOff, undoLive } from "../apps";
import { Button, isWide, Meta, toast } from "../components";
import { ago } from "../ideas";

type Step = "ship" | "undo" | "off";

/** How often it is looked for while it is on its way. */
const LOOK_MS = 3000;

export function LiveApp(props: { newest: AppView; live: Live | null; onChange: (live: Live) => void; onLook: () => void }) {
  const asking = signal<Step | null>(null);
  const busy = signal(false);
  const note = signal("");
  let alive = true;
  cleanup(() => (alive = false));
  const onWay = () => props.live?.state === "sending" || props.live?.state === "checking";
  effect(() => {
    if (!onWay()) return;
    const timer = setInterval(props.onLook, LOOK_MS);
    cleanup(() => clearInterval(timer));
  });
  const there = () => isThere(props.live);
  const isNewest = () => there() && props.live!.view_id === props.newest.id;
  const size = () => (isWide() ? "sm" : "md");
  const words = (): { ask: string; yes: string } => {
    const live = props.live;
    if (asking() === "undo") {
      if (live?.state === "off") return { ask: "Put it back on the internet? Anyone with the address can open it.", yes: "Put it back" };
      return { ask: `Put back what was live before, from ${ago(live?.undo?.at_ms ?? 0)}? It takes a moment. What people saved in the app stays as it is now: Undo can't change that.`, yes: "Undo" };
    }
    if (asking() === "off") return { ask: "Take it off the internet? Its address stops working for everyone. You can put it back.", yes: "Take it off" };
    if (there()) return { ask: "Replace what is live with this version? The address stays the same, and Undo puts the old one back.", yes: "Update it" };
    return { ask: "Put this version on the internet? Anyone with the address can open it.", yes: "Put it live" };
  };
  const act = async () => {
    const step = asking();
    if (busy() || !step) return;
    busy.set(true);
    note.set("");
    const live = props.live;
    try {
      const after = await (step === "ship" ? putLive(props.newest.id, live) : step === "undo" ? undoLive(live!) : takeOff(live!));
      if (alive) props.onChange(after);
    } catch (error) {
      if (!alive) return;
      note.set(liveFailure(error));
      props.onLook();
    }
    asking.set(null);
    busy.set(false);
  };
  const ask = (step: Step) => {
    note.set("");
    asking.set(step);
  };
  const copy = async () => {
    try {
      await Clipboard.writeText(props.live?.url ?? "");
      toast("Copied");
    } catch {
      note.set("Couldn't copy it. Open it, and copy its address there.");
    }
  };
  const open = () => void openUrl(props.live?.url ?? "").catch(() => note.set("Couldn't open it. Copy its address instead."));
  const line = () => {
    const live = props.live;
    if (busy() && asking() !== "off") return "Putting it on the internet…";
    if (live?.state === "sending") return "Putting it on the internet…";
    if (live?.state === "checking") return live.late ? "It was sent, but its page doesn't answer as it should yet. Laelaps keeps looking." : "Sent. Checking that its page opens…";
    if (live?.state === "live") return `Live, put there ${ago(live.at_ms ?? 0)}${live.by ? ` by ${live.by}` : ""}.${isNewest() ? "" : " The version above isn't live yet."}`;
    if (live?.state === "off") return `Taken off the internet ${ago(live.at_ms ?? 0)}.`;
    return "";
  };
  return (
    <View testID="live-app" class="gap-2 border-t border-border pt-3">
      <If when={!!line()}>
        <Meta testID="live-app-line">{line()}</Meta>
      </If>
      <If when={there()}>
        <Text testID="live-app-address" class="text-row text-foreground">{props.live!.url.replace(/^https:\/\//, "")}</Text>
      </If>
      <If
        when={asking() !== null}
        else={
          <View class="flex-row flex-wrap items-center gap-2">
            <If when={!isNewest() && !onWay()}>
              <Button testID="live-app-ship" size={size()} label={there() ? "Update the live app" : "Put it live"} onPress={() => ask("ship")} />
            </If>
            <If when={there()}>
              <Button testID="live-app-open" size={size()} label="Open the live app" onPress={open} />
              <Button testID="live-app-copy" variant="ghost" size={size()} label="Copy address" onPress={() => void copy()} />
            </If>
            <If when={!!props.live?.undo && props.live.state !== "sending"}>
              <Button testID="live-app-undo" variant="ghost" size={size()} label={props.live!.state === "off" ? "Put it back" : "Undo"} onPress={() => ask("undo")} />
            </If>
            <If when={there() && props.live!.state !== "sending"}>
              <Button testID="live-app-off" variant="ghost" size={size()} label="Take it off" onPress={() => ask("off")} />
            </If>
          </View>
        }
      >
        <View testID="live-app-ask" class="gap-2">
          <Text class="text-row leading-[1.45] text-foreground">{words().ask}</Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button testID="live-app-yes" variant="primary" size={size()} label={words().yes} busy={busy()} disabled={busy()} onPress={() => void act()} />
            <Button testID="live-app-no" variant="ghost" size={size()} label="Not now" disabled={busy()} onPress={() => asking.set(null)} />
          </View>
        </View>
      </If>
      <If when={!!note() || !!props.live?.failed}>
        <Text testID="live-app-note" class="text-row leading-[1.45] text-destructive">{note() || props.live!.failed!}</Text>
      </If>
    </View>
  );
}
