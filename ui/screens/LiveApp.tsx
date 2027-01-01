// An app on the internet (APP-004), in the card of the app a task built: "Put it live", then its address,
// Undo and the way off. Each of them asks first, in a sentence that says what it does and what it can't.

import { cleanup, Clipboard, effect, openUrl, signal, Text, View } from "nsh";
import { type AppView, declineLive, isThere, type LiveApp as Live, liveFailure, openApp, putLive, takeOff, turnDoor, undoLive } from "../apps";
import { Button, isWide, Meta, toast } from "../components";
import { session } from "../hub";
import { ago } from "../ideas";

type Step = "ship" | "undo" | "off" | "no" | "door";
/** A question, with what the person saw when it opened: their yes is to that, whatever comes in meanwhile. */
type Question = { step: Step; view: string; number: number; server: boolean; live: Live | null; mine: boolean; choose: boolean };

/** Who gets in where Cloudflare asks for a sign-in (APP-009). */
const LISTED = "Only people on the sign-in list can open it.";
/** How often it is looked for while it is on its way. */
const LOOK_MS = 3000;

export function LiveApp(props: { newest: AppView; live: Live | null; choose?: boolean; onChange: (live: Live | null) => void; onLook: () => void }) {
  const asking = signal<Question | null>(null);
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
  /** What waits for a second person's yes, and whether that is somebody else's than whoever asked. */
  const waits = () => props.live?.asked;
  const mine = () => waits()?.by.id === session()?.user?.id;
  /** It waits for a yes to opening what is live already, and to nothing new. */
  const opening = () => there() && !!waits() && waits()!.view_id === props.live!.view_id;
  const size = () => (isWide() ? "sm" : "md");
  const words = (): { ask: string; yes: string } => {
    const q = asking();
    if (!q) return { ask: "", yes: "" };
    const live = q.live;
    if (q.step === "undo") {
      if (live?.state === "off") return { ask: `Put it back on the internet? ${live.closed ? LISTED : "Anyone with the address can open it."}`, yes: "Put it back" };
      return { ask: `Put back what was live before, from ${ago(live?.undo?.at_ms ?? 0)}? It takes a moment. What people saved in the app stays as it is now: Undo can't change that.`, yes: "Undo" };
    }
    if (q.step === "no") return q.mine ? { ask: "Take it back? Nothing goes on the internet.", yes: "Take it back" } : { ask: `Say no to it? Nothing goes on the internet, and ${live?.asked?.by.name ?? "whoever asked"} can ask again.`, yes: "Say no" };
    if (q.step === "off") return { ask: "Take it off the internet? Its address stops working for everyone. You can put it back.", yes: "Take it off" };
    if (q.step === "door") return live!.closed ? { ask: "Open it to everyone? Then anyone with the address can use it, without a sign-in.", yes: "Open to everyone" } : { ask: "Close it? Then only the people here can open it, after a sign-in.", yes: "Close it" };
    if (isThere(live) && q.view === live!.view_id) return { ask: "Open it to everyone? Then anyone with the address can use it, without a sign-in.", yes: "Open to everyone" };
    if (isThere(live)) {
      const shuts = q.server && !live!.server ? ` From then on it keeps what people save, and ${live!.closed ? "still " : ""}only people on the sign-in list can open it.` : "";
      return { ask: `Replace what is live with version ${q.number}? The address${q.server && live!.server ? " and what people saved stay" : " stays"} the same, and Undo puts the old one back.${shuts}`, yes: "Update it" };
    }
    if (q.server) return { ask: `Put version ${q.number} on the internet? ${LISTED} It keeps what they save.`, yes: "Put it live" };
    if (q.choose) return { ask: `Put version ${q.number} on the internet? Everyone with the address can open it, or only the people here, after a sign-in. You can change that later.`, yes: "For everyone" };
    return { ask: `Put version ${q.number} on the internet? Anyone with the address can open it, unless Cloudflare asks for a sign-in there.`, yes: "Put it live" };
  };
  /** A first time, where who can open it is theirs to say. */
  const choosing = () => asking()?.step === "ship" && asking()!.choose && !asking()!.server && !isThere(asking()!.live);
  const act = async (shut = false) => {
    const q = asking();
    if (busy() || !q) return;
    busy.set(true);
    note.set("");
    try {
      const after = await (q.step === "no" ? declineLive(q.view) : q.step === "ship" ? putLive(q.view, q.server || shut || (q.choose && isThere(q.live) && q.live!.closed === true && q.view !== q.live!.view_id), q.live) : q.step === "door" ? turnDoor(q.live!, q.live!.closed === true) : q.step === "undo" ? undoLive(q.live!) : takeOff(q.live!));
      if (alive) props.onChange(after);
    } catch (error) {
      if (!alive) return;
      note.set(liveFailure(error));
      props.onLook();
    }
    if (!alive) return;
    asking.set(null);
    busy.set(false);
  };
  const ask = (step: Step) => {
    note.set("");
    const theirs = waits() && (step === "no" || !mine()) ? waits() : undefined;
    asking.set({ step, view: theirs?.view_id ?? props.newest.id, number: theirs?.number ?? props.newest.number, server: (theirs ? theirs.server : props.newest.server) === true || props.live?.server === true, live: props.live, mine: mine(), choose: props.choose === true });
  };
  const look = async () => {
    const said = await openApp(waits()!.view_id);
    if (alive) note.set(said);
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
    if (busy() && asking()?.step === "door") return "Changing who can open it…";
    if (busy() && (asking()?.step === "ship" || asking()?.step === "undo")) return "Putting it on the internet…";
    if (opening()) return mine() ? "Waiting for the yes of someone else here to open it to everyone." : `${waits()!.by.name} wants to open it to everyone, ${ago(waits()!.at_ms)}. It takes your yes too.`;
    if (waits()) {
      const since = waits()!.server ? "since it keeps what people save" : "since anyone could open it";
      return mine() ? `Waiting for the yes of someone else here, ${since}.` : `${waits()!.by.name} wants to put version ${waits()!.number} on the internet, ${ago(waits()!.at_ms)}. It takes your yes too, ${since}.`;
    }
    if (live?.wiping) return "Deleting what people saved in it…";
    if (live?.state === "sending") return "Putting it on the internet…";
    if (live?.state === "checking" && live.new_address) return `Sent. The address is new, so it takes about two minutes until it opens${live.closed ? "" : " for everyone"}…`;
    if (live?.closing) return "Closing it. Until Laelaps has seen it closed, anyone with the address may still get in.";
    if (live?.state === "checking" && live.late && live.server && live.closed) return "It was sent, but Cloudflare doesn't ask for its sign-in there yet. Until it does, the app stays shut. Laelaps keeps looking.";
    if (live?.state === "checking") return live.late ? "It was sent, but its page doesn't answer as it should yet. Laelaps keeps looking." : "Sent. Checking that its page opens…";
    if (live?.state === "live") return `Live, put there ${ago(live.at_ms ?? 0)}${live.by ? ` by ${live.by}` : ""}.${live.closed ? ` ${LISTED}` : ""}${isNewest() ? "" : " The version above isn't live yet."}`;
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
            <If when={opening() && !mine()}>
              <Button testID="live-app-agree" size={size()} label="Open to everyone" onPress={() => ask("ship")} />
            </If>
            <If when={!isNewest() && !onWay() && !(waits() && mine()) && !opening()}>
              <Button testID="live-app-ship" size={size()} label={there() ? "Update the live app" : "Put it live"} onPress={() => ask("ship")} />
            </If>
            <If when={!!waits() && waits()!.view_id !== props.newest.id && !opening()}>
              <Button testID="live-app-look" size={size()} label={`Open version ${waits()!.number}`} onPress={() => void look()} />
            </If>
            <If when={!!waits()}>
              <Button testID="live-app-decline" variant="ghost" size={size()} label={mine() ? "Take it back" : "Say no"} onPress={() => ask("no")} />
            </If>
            <If when={there()}>
              <Button testID="live-app-open" size={size()} label="Open the live app" onPress={open} />
              <Button testID="live-app-copy" variant="ghost" size={size()} label="Copy address" onPress={() => void copy()} />
            </If>
            <If when={!!props.live?.undo && props.live.state !== "sending"}>
              <Button testID="live-app-undo" variant="ghost" size={size()} label={props.live!.state === "off" ? "Put it back" : "Undo"} onPress={() => ask("undo")} />
            </If>
            <If when={there() && props.choose === true && !props.live!.server && (!onWay() || props.live!.closing === true) && !opening()}>
              <Button testID="live-app-door" variant="ghost" size={size()} label={props.live!.closed ? "Open to everyone" : "Only the people here"} onPress={() => ask("door")} />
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
            <If when={choosing()}>
              <Button testID="live-app-yes-shut" size={size()} label="Only the people here" disabled={busy()} onPress={() => void act(true)} />
            </If>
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
