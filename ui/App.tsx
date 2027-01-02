// Laelaps's own screens (plan rev 7, D3; ledger M7-009), one TSX app for the terminal
// (`sm ui`, in a Herdr pane), the hub's web page and a desktop window. The look and arrangement
// follow docs/ux/standard.md: tokens in theme.json, components in components/, the layout's
// defaults and shortcuts in config/defaults.ts.
//
//   signed out:  hub address (native), then the email sign-in: an email address, "check your
//                email", and the link landing (`/signin#token=…`) or a pasted link (screens/SignIn);
//                on the hub's own page also "Continue with GitHub" and its return (`/#/auth/github?…`)
//   signed in:   the shell (components/Shell): on wide screens a sidebar (Needs you, each machine
//                with its sessions, Settings and the account) beside the main pane; on phones the
//                grouped home lists and one page at a time. Pages: a session (screens/Session), a
//                machine (screens/Machine), Settings and its Members sub-page, cloud workspaces
//                (screens/NewTask, Setup: the first visit and Your computer, Workspaces: the copies) and a copy's
//                terminal for Claude Code's sign-in (screens/Terminal); Add a computer
//                is a dialog (a sheet on phones) over the page behind it (screens/Device).
//                Cmd/Ctrl+K opens the palette: every action and every session.

// Geist and Geist Mono (SIL OFL 1.1, fonts/OFL.txt), the theme's font-sans and font-mono: imported
// for their side effect, so each face ships with the app and registers before the first frame.
import "./fonts/Geist-Regular.woff2";
import "./fonts/Geist-Medium.woff2";
import "./fonts/Geist-SemiBold.woff2";
import "./fonts/GeistMono-Regular.woff2";
import "./fonts/GeistMono-Medium.woff2";
import { cleanup, computed, effect, lifecycle, mount, platform, signal, UrlScheme, View } from "nsh";
import { Application, Window } from "nsh/desktop";
import { onScreen } from "./actions";
import { AppShell, CommandPalette, isWide, Meta, type PaletteCommand } from "./components";
import { forgetProfile, loadUi, paletteCommands, runCommand, safeMode, setAppearance, setView, startProfileSync } from "./config/profile";
import { backFromIdea } from "./detours";
import { bindKey, focused, keyOf, loadSidePanel, setSidePanel, sidebarHidden, sidePanel } from "./config/ui";
import { clearSession, hub, load, notice, pageOrigin, session, signOut } from "./hub";
import { addressTarget } from "./address";
import { contextOn } from "./context";
import { ideasOn, loadAskPlace, loadIdeas } from "./ideas";
import { clearOutbox, startOutbox } from "./outbox";
import { hideMain, isMac, keepUpToDate, macBar, MAIN, disconnectMac, showMain, startMac } from "./macApp";
import { onApple, onApplePress } from "./applePush";
import { sayNews } from "./notices";
import { disablePush, refreshPush } from "./push";
import { STATUS, threadStatus } from "./status";
import { computerUnread, go, listed, listError, loadComputer, loaded, machines, machineName, openTask, page, refresh, route, setupNeeded, signinBack, titleOf } from "./store";
import { ApproveDevice } from "./screens/Device";
import { launching, loadLastTask, openBox, clearForm } from "./screens/draft";
import { HomeSidebar, homeUndecided, MainHome, PhoneHome } from "./screens/Home";
import { Idea } from "./screens/Idea";
import { Ideas } from "./screens/Ideas";
import { Machine } from "./screens/Machine";
import { Members } from "./screens/Members";
import { Repos } from "./screens/Repos";
import { Session } from "./screens/Session";
import { Settings } from "./screens/Settings";
import { Terminal } from "./screens/Terminal";
import { NewTask } from "./screens/NewTask";
import { Context, readAsks } from "./screens/Context";
import { Starting } from "./screens/Starting";
import { Computer, Setup } from "./screens/Setup";
import { WorkspacePage, Workspaces } from "./screens/Workspaces";
import { ResetDialog, SafeBanner } from "./screens/Customize";
import { modPaletteCommands } from "./screens/Mods";
import { setPaletteRunner } from "./config/mods";
import { GithubLanding, HubAddress, SignIn, SigningIn } from "./screens/SignIn";

export { signInFailure } from "./screens/SignIn";
export { membersFailure } from "./screens/Members";

const ready = signal(false);
/** The sign-in link being redeemed, if any: only this part of the route decides signed-out screens, so
 * moving between signed-in pages keeps the shell. */
const landing = computed(() => {
  const r = route();
  return r.name === "signin" ? r.token : "";
});
/** GitHub's return being finished (a sign-in, or a link from Settings), if any. */
const githubLanding = computed(() => {
  const r = route();
  return r.name === "github" ? r.params : "";
});
const POLL_MS = 5000;
/** How often the count of suggestions that wait is read. */
const ASKS_MS = 60_000;

const signOutNow = () => void (isMac ? disconnectMac() : Promise.resolve()).then(clearOutbox).then(() => disablePush()).then(forgetProfile).then(clearForm).then(signOut);

/** On the web, the screen the page's address names (address.ts). A sign-in token or GitHub's return
 * is used once, so the address is set back to the page's own at once (it leaves the address bar and
 * history). */
function openAddress(): void {
  if (platform.os !== "web") return;
  const address = UrlScheme.url();
  const target = addressTarget(address);
  if (!target) return;
  if (target.kind === "signin" || target.kind === "device" || target.kind === "github") {
    const origin = pageOrigin(address);
    if (origin) UrlScheme.setUrl(`${origin}/`);
  }
  if (target.kind === "signin") {
    if (target.token) go({ name: "signin", token: target.token });
    else notice.set("That sign-in link is not complete. Ask for a new one.");
  } else if (target.kind === "github") {
    go({ name: "github", params: target.params });
  } else if (target.kind === "device") {
    go({ name: "device", code: target.code });
  } else if (target.kind === "thread") {
    go({ name: "thread", id: target.id });
  } else if (target.kind === "members") {
    if (session()) go({ name: "members" });
  } else if (target.kind === "repos") {
    if (session()) go({ name: "repos" });
  }
}

// ---- the signed-in shell ----------------------------------------------------------------------

/** What the home shows. Its own value, so that a poll with the same answer keeps the page as it is:
 * an open menu, the typed words and the scroll stay. A first visit, with nothing signed in for cloud
 * work yet, shows the steps to it. */
const homeShows = computed((): "setup" | "loading" | "wide" | "phone" => {
  if (setupNeeded()) return "setup";
  if ((!loaded() && !listError()) || homeUndecided(computerUnread())) return "loading";
  return isWide() ? "wide" : "phone";
});

/** The page for the route: the main pane on wide screens, the whole screen on phones. Add a computer
 * is a dialog over the page it was opened from. */
function Page() {
  const r = page();
  if (r.name === "thread") return <Session id={r.id} />;
  if (r.name === "machine") return <Machine id={r.id} />;
  if (r.name === "members") return <Members />;
  if (r.name === "repos") return <Repos />;
  if (r.name === "settings") return <Settings onSignOut={signOutNow} />;
  if (r.name === "context") return <Context />;
  if (r.name === "ideas") return <Ideas />;
  if (r.name === "idea") return <Idea id={r.id} fresh={r.fresh} ask={r.ask} />;
  if (r.name === "workspaces") return <Workspaces />;
  if (r.name === "new-workspace") return <NewTask />;
  if (r.name === "starting") return <Starting />;
  if (r.name === "setup") return <Setup />;
  if (r.name === "computer") return <Computer />;
  if (r.name === "workspace") return <WorkspacePage id={r.id} />;
  if (r.name === "terminal") return <Terminal id={r.id} program={r.program} back={r.back} />;
  const home = homeShows();
  if (home === "setup") return <Setup />;
  if (home === "loading") return <Meta class="p-5">Loading…</Meta>;
  return home === "wide" ? <MainHome /> : <PhoneHome onSignOut={signOutNow} />;
}

/** Where a swipe back (and the back chevron) goes from each page on phones. */
function backOf(): (() => void) | undefined {
  const r = route();
  if (r.name === "home" || r.name === "device") return undefined;
  if (r.name === "members" || r.name === "repos") return () => go({ name: "settings" });
  if (r.name === "idea") return () => go(backFromIdea());
  if (r.name === "workspace") return () => go({ name: "workspaces" });
  if (r.name === "workspaces") return () => go({ name: "computer" });
  if (r.name === "terminal") {
    const id = r.id;
    const back = r.back;
    if (back) return () => go(signinBack(back));
    return () => go({ name: "workspace", id });
  }
  return () => go({ name: "home" });
}

/** The sessions that need a person, in the sidebar's order; `step` 1 is the next after the open one. */
function nextNeedingYou(step: 1 | -1): void {
  const list = listed().filter((t) => threadStatus(t) === "needs_you");
  if (list.length === 0) return;
  const r = route();
  const at = list.findIndex((t) => (r.name === "thread" ? t.thread_id === r.id : r.name === "idea" && !!t.idea?.now && t.idea.id === r.id));
  const next = at < 0 ? (step === 1 ? 0 : list.length - 1) : (at + step + list.length) % list.length;
  openTask(list[next]);
}

/** The task of a notification that was pressed, in front. */
function openSaid(id: string): void {
  showMain();
  const task = listed().find((t) => t.thread_id === id);
  if (task) openTask(task);
}

function SignedIn() {
  void refresh();
  void loadComputer();
  void refreshPush();
  void loadIdeas();
  const timer = setInterval(() => void refresh(), POLL_MS);
  cleanup(() => clearInterval(timer));
  void readAsks();
  const asksTimer = setInterval(() => void readAsks(), ASKS_MS);
  cleanup(() => clearInterval(asksTimer));
  if (onApple()) cleanup(onApplePress((id) => go({ name: "thread", id })));
  if (isMac) cleanup(sayNews(listed, loaded, titleOf, openSaid));
  const palette = signal(false);
  cleanup(startProfileSync(lifecycle));
  // Bound again whenever the keys change (a profile arrives, the folder is saved).
  effect(() => {
    const unbind = [
      bindKey("palette", () => palette.set(!palette()), { when: "always" }),
      bindKey("needs-you.next", () => nextNeedingYou(1), { when: "always" }),
      bindKey("needs-you.prev", () => nextNeedingYou(-1), { when: "always" }),
      bindKey("sidebar.toggle", () => sidebarHidden.set(!sidebarHidden()), { when: "always" }),
      // The profile's palette commands that keys.json binds as `command:<id>`.
      ...paletteCommands().map((c) => bindKey(`command:${c.id}`, () => void runCommand(c), { when: "always" })),
    ];
    return () => unbind.forEach((off) => off());
  });
  const commands = (): PaletteCommand[] => [
    // Sessions that need you first, then the rest in the hub's order.
    ...listed()
      .sort((a, b) => Number(threadStatus(b) === "needs_you") - Number(threadStatus(a) === "needs_you"))
      .map((t) => ({
      id: `thread:${t.thread_id}`,
      label: titleOf(t),
      detail: `${machineName(t.machine_id)} · ${STATUS[threadStatus(t)].label}`,
      keywords: [machineName(t.machine_id), t.workspace ?? "", threadStatus(t) === "needs_you" ? "needs you" : ""].filter(Boolean),
      group: "Tasks",
      run: () => openTask(t),
    })),
    ...machines().filter((m) => m.mine !== false).map((m) => ({
      id: `machine:${m.machine_id}`,
      label: machineName(m.machine_id),
      keywords: ["machine", "computer"],
      group: "Computers",
      run: () => go({ name: "machine", id: m.machine_id }),
    })),
    // The profile's commands (a prompt to a session; `sm` ones only where `sm` runs).
    ...paletteCommands().map((c) => ({
      id: `command:${c.id}`,
      label: c.title,
      detail: "sm" in c.run ? `${c.run.as ?? "sm"} ${c.run.sm.join(" ")}` : undefined,
      group: "Your commands",
      shortcut: keyOf(`command:${c.id}`) || undefined,
      run: () => void runCommand(c),
    })),
    // Mods' entries (`palette.commands`, local hosts only).
    ...modPaletteCommands(route().name === "thread" ? (route() as { id: string }).id : null),
    { id: "needs-you.next", label: "Next waiting for you", group: "Actions", shortcut: keyOf("needs-you.next") || undefined, run: () => nextNeedingYou(1) },
    { id: "needs-you.prev", label: "Previous waiting for you", group: "Actions", shortcut: keyOf("needs-you.prev") || undefined, run: () => nextNeedingYou(-1) },
    { id: "home", label: "Go home", group: "Actions", run: () => go({ name: "home" }) },
    { id: "device", label: "Add a computer", group: "Actions", keywords: ["approve", "laelaps login", "sm login", "code"], run: () => go({ name: "device", code: "" }) },
    { id: "new-workspace", label: "New task", group: "Actions", keywords: ["cloud", "workspace", "repo", "start"], run: openBox },
    { id: "computer", label: "Your computer", group: "Actions", keywords: ["cloud", "sign in", "claude", "chatgpt", "github"], run: () => go({ name: "computer" }) },
    { id: "workspaces", label: "Task copies", group: "Actions", keywords: ["cloud", "sandbox", "workspaces"], run: () => go({ name: "workspaces" }) },
    ...(contextOn() ? [{ id: "context", label: "Context", group: "Actions", keywords: ["decisions", "plans", "ideas", "knowledge"], run: () => go({ name: "context" }) }] : []),
    ...(ideasOn() ? [{ id: "ideas", label: "Ideas", group: "Actions", keywords: ["page", "talk", "think"], run: () => go({ name: "ideas" }) }] : []),
    { id: "members", label: "Members", group: "Actions", run: () => go({ name: "members" }) },
    { id: "settings", label: "Settings", group: "Actions", run: () => go({ name: "settings" }) },
    { id: "notifications", label: "Notifications", group: "Actions", keywords: ["push"], run: () => go({ name: "settings" }) },
    { id: "sidebar.toggle", label: "Show or hide the sidebar", group: "Actions", shortcut: keyOf("sidebar.toggle") || undefined, run: () => sidebarHidden.set(!sidebarHidden()) },
    { id: "side-panel.toggle", label: sidePanel() ? "Hide the side panel" : "Show the side panel", group: "Actions", keywords: ["steps", "files"], run: () => setSidePanel(!sidePanel()) },
    focused()
      ? { id: "view-full", label: "Show everything", group: "Actions", keywords: ["full", "focused", "more", "view"], run: () => void setView("full") }
      : { id: "view-focused", label: "Show less: ideas first", group: "Actions", keywords: ["focused", "full", "simple", "view"], run: () => void setView("focused") },
    { id: "appearance-dark", label: "Appearance: dark", group: "Actions", keywords: ["theme"], run: () => void setAppearance("dark") },
    { id: "appearance-light", label: "Appearance: light", group: "Actions", keywords: ["theme"], run: () => void setAppearance("light") },
    { id: "appearance-system", label: "Appearance: system", group: "Actions", keywords: ["theme"], run: () => void setAppearance("system") },
    { id: "signout", label: "Sign out", group: "Actions", run: signOutNow },
  ];
  // A mod's button may run a palette command by its id (not sign out, not another mod's).
  setPaletteRunner((id) => {
    const command = commands().find((c) => c.id === id);
    command?.run();
    return !!command;
  });
  cleanup(() => setPaletteRunner(null));
  const device = () => {
    const r = route();
    return r.name === "device" ? r : null;
  };
  return (
    <AppShell
      sidebar={() => <HomeSidebar onPalette={() => palette.set(true)} onSignOut={signOutNow} />}
      main={() => <>{() => Page()}</>}
      narrow={() => <>{() => Page()}</>}
      onSwipeBack={backOf()}
      overlays={
        <>
          <CommandPalette open={palette()} onClose={() => palette.set(false)} commands={palette() ? [...onScreen(false), ...commands(), ...onScreen(true)] : commands()} />
          {() => (device() ? <ApproveDevice code={device()!.code} onClose={() => go(page())} /> : null)}
        </>
      }
    />
  );
}

function App() {
  // The UI profile (cached, or the local folder) applies before the hub answers anything.
  void loadSidePanel();
  void Promise.all([loadUi(), load(), loadLastTask(), loadAskPlace()]).then(() => {
    openAddress();
    ready.set(true);
    void startMac();
  });
  if (isMac) {
    macBar();
    cleanup(Application.on("reopen", showMain));
    cleanup(keepUpToDate());
  }
  // Queued messages go out every few seconds while any wait; a 401 leaves them for the next sign-in.
  const stopOutbox = startOutbox();
  cleanup(stopOutbox);
  // A start that waits on its person ends with their session.
  effect(() => {
    if (!session()) launching.set(null);
  });
  const resetting = signal(false);
  return (
    <View class="flex-1 bg-background font-sans text-foreground">
      <If when={safeMode()}>
        <SafeBanner onReset={() => resetting.set(true)} />
      </If>
      <ResetDialog open={resetting()} onClose={() => resetting.set(false)} />
      {() => {
        if (!ready()) return <Meta class="p-4">Loading…</Meta>;
        if (!hub()) return <HubAddress />;
        if (landing()) return <SigningIn token={landing()} />;
        if (githubLanding()) return <GithubLanding params={githubLanding()} />;
        if (!session()) return <SignIn />;
        return <SignedIn />;
      }}
    </View>
  );
}

mount(() => (
  <Window id={MAIN} closeOnPress={!isMac} onClosePress={isMac ? hideMain : undefined}>
    {App}
  </Window>
));

// Used by the tests' sign-out path.
export { clearSession };
