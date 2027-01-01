// The app a task built (APP-003), in its conversation: one press opens it in the browser, privately,
// before anything goes live. Earlier versions stay one press away. Under it, going live (LiveApp.tsx).
// A task that built two apps has a card for each.

import { cleanup, effect, signal, Text, untracked, View } from "nsh";
import { type AppView, type LiveApp as Live, listApps, openApp, type Shown } from "../apps";
import { Button, isWide, Meta } from "../components";
import { ago } from "../ideas";
import { LiveApp } from "./LiveApp";

/** How often it is looked for while the task runs. */
const LOOK_MS = 15_000;

export function AppCard(props: { thread: string; running: boolean }) {
  const shown = signal<Shown>({ apps: [], live: {}, can: false, choose: false });
  let alive = true;
  cleanup(() => (alive = false));
  const look = () =>
    void listApps(props.thread).then(
      (found) => {
        if (alive && JSON.stringify(found) !== JSON.stringify(untracked(shown))) shown.set(found);
      },
      // A hub without them, or one that can't be reached now: what is here stays.
      () => {},
    );
  // On opening and each time a run ends, and now and then while one goes on.
  effect(() => {
    if (!props.running) return look();
    look();
    const timer = setInterval(look, LOOK_MS);
    cleanup(() => clearInterval(timer));
  });
  const which = () => [...new Set(shown().apps.map((a) => a.app))];
  return (
    <Each of={which()} key={(app) => app}>
      {(app) => (
        <OneApp
          apps={shown().apps.filter((a) => a.app === app())}
          can={shown().can}
          choose={shown().choose}
          live={shown().live[app()] ?? null}
          onLook={look}
          onChange={(live) => shown.set({ ...shown(), live: { ...shown().live, [app()]: live } })}
        />
      )}
    </Each>
  );
}

function OneApp(props: { apps: AppView[]; can: boolean; choose: boolean; live: Live | null; onLook: () => void; onChange: (live: Live | null) => void }) {
  const apps = () => props.apps;
  const earlier = signal(false);
  const busy = signal(false);
  const note = signal("");
  let alive = true;
  cleanup(() => (alive = false));
  const open = async (app: AppView) => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    const said = await openApp(app.id);
    if (!alive) return;
    note.set(said);
    busy.set(false);
  };
  const newest = () => apps()[0]!;
  const size = () => (isWide() ? "sm" : "md");
  return (
    <If when={apps().length > 0}>
      <View testID="task-app" class="gap-3 rounded-md bg-raised p-4">
        <View class="gap-0.5">
          <Text class="text-body font-medium text-foreground max-wide:text-input">{newest().title}</Text>
          <Meta testID="task-app-version">{`Version ${newest().number} · ${ago(newest().created_at_ms)}`}</Meta>
        </View>
        <Text class="text-row leading-[1.45] text-muted-foreground">You can try it before anything goes live. Only people signed in to this Laelaps can open it.</Text>
        <View class="flex-row flex-wrap items-center gap-2">
          <Button testID="task-app-open" variant="primary" size={size()} label="Open the app" disabled={busy()} onPress={() => void open(newest())} />
          <If when={apps().length > 1}>
            <Button testID="task-app-earlier" variant="ghost" size={size()} label={earlier() ? "Hide earlier versions" : "Earlier versions"} onPress={() => earlier.set(!earlier())} />
          </If>
        </View>
        <If when={newest().server === true}>
          <Text testID="task-app-server" class="text-row leading-[1.45] text-muted-foreground">What people save in it is there for everyone who opens this version. It is deleted after a week without use.</Text>
        </If>
        <If when={earlier()}>
          <Each of={apps().slice(1)} key={(a) => a.id}>
            {(app) => (
              <View class="flex-row items-center gap-2">
                <Meta class="flex-1">{`Version ${app().number} · ${ago(app().created_at_ms)}`}</Meta>
                <Button testID={`task-app-open-${app().number}`} size={size()} label="Open" accessibilityLabel={`Open version ${app().number}`} disabled={busy()} onPress={() => void open(app())} />
              </View>
            )}
          </Each>
        </If>
        <If when={!!note()}>
          <Text testID="task-app-note" class="text-row text-destructive">{note()}</Text>
        </If>
        <If when={props.can}>
          <LiveApp newest={newest()} live={props.live} choose={props.choose} onLook={props.onLook} onChange={props.onChange} />
        </If>
      </View>
    </If>
  );
}
