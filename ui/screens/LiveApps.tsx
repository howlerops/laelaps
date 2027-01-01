// The apps on the internet (APP-004), in Settings: each with its address and the way off, also those whose
// task was deleted. Everything else about one is in the task that built it (LiveApp.tsx). One that was taken
// off and still has what people saved stays here too, since this is where that can be deleted (APP-010).

import { cleanup, openUrl, signal, Text, View } from "nsh";
import { isThere, type LiveApp, liveFailure, listLive, takeOff, wipeSaved } from "../apps";
import { Button, isWide, SectionLabel } from "../components";
import { session } from "../hub";
import { ago } from "../ideas";

const shown = (app: LiveApp) => isThere(app) || app.wiping === true || (app.state === "off" && app.kept === true);

export function LiveApps() {
  const apps = signal<LiveApp[]>([]);
  const asking = signal("");
  const busy = signal(false);
  const note = signal<{ id: string; words: string }>({ id: "", words: "" });
  let alive = true;
  cleanup(() => (alive = false));
  // A Laelaps without them, or one that can't be reached now, shows none.
  const look = () => void listLive().then((found) => alive && apps.set(found.filter(shown)), () => {});
  look();
  const admin = session()?.role === "owner" || session()?.role === "admin";
  /** Whether what it saved can be deleted: only off the internet, and by who may. */
  const wipes = (app: LiveApp) => admin && app.kept === true && app.state === "off";
  const mine = (app: LiveApp) => app.wipe?.by.id === session()?.user?.id;
  const off = async (app: LiveApp, yes = true) => {
    if (busy()) return;
    busy.set(true);
    note.set({ id: "", words: "" });
    try {
      const after = await (wipes(app) ? wipeSaved(app, yes) : takeOff(app));
      if (!alive) return;
      apps.set(shown(after) ? apps().map((a) => (a.id === app.id ? after : a)) : apps().filter((a) => a.id !== app.id));
      if (after.failed) note.set({ id: app.id, words: after.failed });
    } catch (error) {
      if (!alive) return;
      note.set({ id: app.id, words: liveFailure(error) });
      look();
    }
    asking.set("");
    busy.set(false);
  };
  const open = (app: LiveApp) => void openUrl(app.url).catch(() => note.set({ id: app.id, words: "Couldn't open it. Its address is above." }));
  const size = () => (isWide() ? "sm" : "md");
  return (
    <If when={apps().length > 0}>
      <View testID="settings-live-apps" class="gap-2">
        <SectionLabel class="px-4">Apps on the internet</SectionLabel>
        <View class="overflow-hidden rounded-lg bg-card">
          <Each of={apps()} key={(app) => app.id}>
            {(app) => (
              <View testID={`live-${app().id}`} class="ml-4 gap-2 border-t border-border py-3 pr-4 first:border-t-0">
                <View class="gap-0.5">
                  <Text class="text-body font-medium text-foreground max-wide:text-input">{app().title}</Text>
                  <Text class="text-meta text-muted-foreground">{app().wiping ? "Off the internet. Deleting what people saved…" : !isThere(app()) ? `Off the internet since ${ago(app().at_ms ?? 0)}. It still has what people saved.` : `${app().url.replace(/^https:\/\//, "")} · ${ago(app().at_ms ?? 0)}${app().by ? ` by ${app().by}` : ""}${app().closed ? " · sign-in needed" : ""}`}</Text>
                  <If when={wipes(app()) && !!app().wipe}>
                    <Text testID={`live-${app().id}-wipe-line`} class="text-row leading-[1.45] text-foreground">
                      {mine(app()) ? "Waiting for the yes of someone else here to delete what people saved." : `${app().wipe!.by.name} wants to delete what people saved, ${ago(app().wipe!.at_ms)}. It takes your yes too.`}
                    </Text>
                  </If>
                </View>
                <If
                  when={asking() === app().id}
                  else={
                    <View class="flex-row flex-wrap items-center gap-2">
                      <If when={isThere(app())}>
                      <Button testID={`live-${app().id}-open`} size={size()} label="Open" accessibilityLabel={`Open ${app().title}`} onPress={() => open(app())} />
                      <Button testID={`live-${app().id}-off`} variant="ghost" size={size()} label="Take it off" accessibilityLabel={`Take ${app().title} off the internet`} disabled={busy()} onPress={() => asking.set(app().id)} />
                      </If>
                      <If when={wipes(app()) && !(app().wipe && mine(app()))}>
                        <Button testID={`live-${app().id}-wipe`} variant="ghost" size={size()} label="Delete what it saved" accessibilityLabel={`Delete what people saved in ${app().title}`} disabled={busy()} onPress={() => asking.set(app().id)} />
                      </If>
                      <If when={wipes(app()) && !!app().wipe}>
                        <Button testID={`live-${app().id}-wipe-no`} variant="ghost" size={size()} label={mine(app()) ? "Take it back" : "Say no"} disabled={busy()} onPress={() => void off(app(), false)} />
                      </If>
                    </View>
                  }
                >
                  <Text class="text-row leading-[1.45] text-foreground">
                    {wipes(app()) ? `Delete everything people saved in ${app().title}? Nobody can bring it back. Its versions that saved things can't go live again either, and a new one starts empty.` : "Take it off the internet? Its address stops working for everyone. The task that built it can put it back."}
                  </Text>
                  <View class="flex-row flex-wrap items-center gap-2">
                    <Button testID={`live-${app().id}-yes`} variant={wipes(app()) ? "destructive" : "primary"} size={size()} label={wipes(app()) ? "Delete it for good" : "Take it off"} busy={busy()} disabled={busy()} onPress={() => void off(app())} />
                    <Button testID={`live-${app().id}-no`} variant="ghost" size={size()} label="Not now" disabled={busy()} onPress={() => asking.set("")} />
                  </View>
                </If>
                <If when={note().id === app().id}>
                  <Text class="text-row leading-[1.45] text-destructive">{note().words}</Text>
                </If>
              </View>
            )}
          </Each>
        </View>
      </View>
    </If>
  );
}
