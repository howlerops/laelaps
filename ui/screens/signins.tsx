// Your sign-ins (standard §7 Your computer): Claude and ChatGPT, kept on your computer in the cloud (the
// workspace `home`, made by the first sign-in and woken when it is asleep), and GitHub's accounts.
// The first visit, New task, Your computer and an idea all show them through this, so there is one way in.
//
// "Sign in" opens the sign-in program on that computer and comes back to the page it left
// (`back`); GitHub's is a trip to github.com, with the New task form kept in storage.

import type { JSX } from "nsh";
import { cleanup, openUrl, signal, Storage, Text, View } from "nsh";
import { Button, Meta, StatusDot, Trail } from "../components";
import { githubFailure, githubHere, githubNote, githubOffNote, signInOptions, startGithub } from "../github";
import {
  ApiError,
  createWorkspace,
  getSignins,
  getWorkspace,
  homeName,
  hub,
  listWorkspaces,
  ownWorkspaces,
  reaches,
  session,
  SIGNIN_PROGRAM,
  type SigninKind,
  signinHome,
  type Signins,
  signinSources,
  startedNote,
  startWorkspace,
  type Workspace,
  workspaceBody,
  workspaceFailure,
  writeDraft,
} from "../hub";
import { githubLine, listGithubRepos, partialInstallations, type RepoList, repoListFailure } from "../repos";
import type { Status } from "../status";
import { cloud, computer, go, LAST_LOGIN_KEY, type SigninBack } from "../store";
import { draft, formOf } from "./draft";

/** The New task form kept in storage for a GitHub connect (a full-page trip), M7-012c. */
export const DRAFT_KEY = "laelaps.workspaces.draft";
/** The caller's own workspaces whose sign-ins the page reads, at most. */
const SIGNIN_READS = 12;
/** How long the page waits for a sign-in workspace to run, and how often it looks. */
const START_WAIT_MS = 90_000;
const START_POLL_MS = 1500;


/** The sign-in the person went to the terminal for, checked once on the way back. */
let pendingSignin: { id: string; kind: SigninKind } | null = null;

/** What a sign-in row shows: connected, not connected, still being read, or unreadable. */
export type SigninState = "on" | "off" | "checking" | "unknown";
export const STATE_LABEL: Record<SigninState, string> = { on: "Connected", off: "Not connected", checking: "Checking…", unknown: "Couldn't check" };
const STATE_DOT: Record<SigninState, Status> = { on: "done", off: "offline", checking: "idle", unknown: "failed" };
export const KIND_NAME: Record<SigninKind, string> = { claude: "Claude", chatgpt: "ChatGPT" };
export const KIND_ACTION: Record<SigninKind, string> = { claude: "Sign in to Claude", chatgpt: "Sign in with ChatGPT" };
/** A workspace's sign-ins as read: the answer, or still being read, or unreadable. */
type Read = Signins | "checking" | "unknown";

/** A plain-words line for a failed or refused call (none for a 401: the app signs in again). */
export const failure = (error: unknown) => (error instanceof ApiError && error.status === 401 ? "" : workspaceFailure(error));

/** The sign-ins and how to make them, for the page that shows them; `back` is that page. `made` is the
 * machine of the workspace made for the person's ideas, whose copy is never the one to copy. */
export function useSignins(back: SigninBack, onRepos?: (repos: RepoList) => void, made?: () => string | null | undefined) {
  const returned = pendingSignin;
  pendingSignin = null;
  const { loginFrom } = draft;
  const me = session()?.user?.id ?? null;
  /** The org's workspaces, and this device's last sign-in source. */
  const list = signal<Workspace[]>([]);
  const last = signal<string | null>(null);
  /** The list has come back: until then the sign-ins read "Checking…". */
  const loaded = signal(false);
  /** The sign-ins of the caller's own workspaces, by id. */
  const reads = signal<Record<string, Read>>({});
  const message = signal("");
  /** A sign-in on its way: what the page is doing ("Waking your computer…"). */
  const signinStep = signal("");
  const signinKind = signal<SigninKind | "">("");
  const signinMessage = signal("");
  const signinNote = signal("");
  /** The repos the person's connected GitHub accounts reach (M6-001c), and why not when not. */
  const github = signal<RepoList | null>(null);
  const githubError = signal("");
  /** Whether "Connect GitHub" works here (the hub's own page, with GitHub on), else why not. */
  const linkReady = signal(false);
  const linkOff = signal("");
  const linkNote = signal("");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const accounts = () => github()?.accounts ?? [];

  // ---- the sign-ins ----
  const answered = (): Record<string, Signins | undefined> => {
    const out: Record<string, Signins | undefined> = {};
    for (const [id, read] of Object.entries(reads())) if (typeof read === "object") out[id] = read;
    return out;
  };
  const forIdeas = typeof back === "object";
  /** Whose sign-ins count here: for ideas the originals, and copies only where none of those has one. */
  const originals = () => (forIdeas ? list().filter((w) => !w.login_from) : list());
  const holds = (id: string) => !!answered()[id]?.claude || !!answered()[id]?.chatgpt;
  /** For ideas, another workspace of the caller's that holds a sign-in where `id` holds none: there is no
   * chooser on that page, and nobody signs in twice. */
  const holder = (id: string) => {
    if (!forIdeas || holds(id)) return id;
    const others = ownWorkspaces(list(), me).filter((w) => holds(w.workspace_id) && (!w.machine_id || w.machine_id !== made?.()));
    return (others.find((w) => !w.login_from) ?? others[0])?.workspace_id ?? id;
  };
  const home = () => {
    // What copies were made from says which one it is, so they count for that.
    const id = signinHome(list(), me, last(), answered());
    return holder(!id || originals().some((w) => w.workspace_id === id) ? id : signinHome(originals(), me, last(), answered()));
  };
  /** Where this workspace's sign-ins come from: the one picked, if still the caller's, else the home. */
  const source = () => {
    const picked = loginFrom();
    return picked && ownWorkspaces(originals(), me).some((w) => w.workspace_id === picked) ? holder(picked) : home();
  };
  const sourceOf = () => list().find((w) => w.workspace_id === source()) ?? null;
  const sources = () => signinSources(list(), me, source(), answered());
  const stateOf = (kind: SigninKind): SigninState => {
    if (!loaded()) return "checking";
    const id = source();
    // For ideas, one that is still being read may be the one that has it.
    if (forIdeas && !holds(id) && Object.values(reads()).includes("checking")) return "checking";
    if (!id) return "off";
    const read = reads()[id];
    if (read === undefined || read === "checking") return "checking";
    if (read === "unknown") return "unknown";
    return read[kind] ? "on" : "off";
  };
  const githubState = (): SigninState => {
    if (!github()) return "checking";
    return accounts().some((a) => a.connected) ? "on" : "off";
  };
  const readSignins = async (id: string): Promise<Signins | null> => {
    reads.set({ ...reads(), [id]: "checking" });
    try {
      const answer = await getSignins(id);
      if (alive) reads.set({ ...reads(), [id]: answer });
      return answer;
    } catch {
      if (alive) reads.set({ ...reads(), [id]: "unknown" });
      return null;
    }
  };
  const listed = (w: Workspace) => {
    const next = [...list().filter((x) => x.workspace_id !== w.workspace_id), w];
    list.set(next);
    cloud.set(next);
  };

  // ---- GitHub ----
  void listGithubRepos().then(
    (repos) => {
      if (!alive) return;
      github.set(repos);
      onRepos?.(repos);
    },
    (error) => {
      if (!alive) return;
      github.set({ accounts: [], installations: [], repos: [], install_url: null, master_key: true, truncated: false });
      githubError.set(repoListFailure(error));
    },
  );
  if (githubHere(hub())) {
    void signInOptions().then((options) => {
      if (!alive) return;
      linkReady.set(options.github);
      linkOff.set(options.github ? "" : githubOffNote(options));
    });
  } else {
    const at = (hub() ?? "").replace(/^https?:\/\//, "");
    linkOff.set(at ? `Connect GitHub accounts on Laelaps's own web page, ${at}.` : "Connect GitHub accounts on Laelaps's own web page.");
  }
  /** Connects a GitHub account (GitHub's account picker when one is connected already). The page
   * leaves for GitHub, so the form is kept in storage first, and restored on the return here. */
  const connect = () => {
    githubNote.set("");
    linkNote.set("");
    void (async () => {
      if (back === "new-workspace") await draft.files.settled();
      if (back === "new-workspace") await Storage.setItem(DRAFT_KEY, writeDraft(formOf(), Date.now()));
      try {
        await startGithub(hub() ?? "", true, { selectAccount: accounts().length > 0, back: typeof back === "object" || back === "starting" ? "computer" : back });
      } catch (error) {
        await Storage.removeItem(DRAFT_KEY);
        if (alive) linkNote.set(githubFailure(error));
      }
    })();
  };

  // ---- loading ----
  void (async () => {
    try {
      const [all, lastId] = await Promise.all([listWorkspaces(), Storage.getItem(LAST_LOGIN_KEY)]);
      if (!alive) return;
      cloud.set(all);
      list.set(all);
      last.set(lastId);
      loaded.set(true);
      // The home and the picked one first, then the caller's others (some, for the chooser).
      const ids = [returned?.id ?? "", signinHome(all, me, lastId, {}), loginFrom(), ...ownWorkspaces(all, me).map((w) => w.workspace_id)].filter(Boolean);
      const unique = [...new Set(ids)].filter((id) => all.some((w) => w.workspace_id === id)).slice(0, SIGNIN_READS);
      await Promise.all(unique.map((id) => readSignins(id)));
      if (!alive) return;
      const mine = home();
      const held = reads()[mine];
      if (typeof held === "object") computer.set({ id: mine, signins: held });
      if (!returned) return;
      // Back from the terminal: did the sign-in take?
      const read = reads()[returned.id];
      if (typeof read !== "object") return;
      if (read[returned.kind]) signinNote.set(`${KIND_NAME[returned.kind]} connected.`);
      else signinMessage.set(`${KIND_NAME[returned.kind]} sign-in didn't finish. Try again.`);
    } catch (error) {
      if (!alive) return;
      message.set(failure(error));
      loaded.set(true);
    }
  })();

  // ---- signing in ----
  const pause = (ms: number) => new Promise<void>((done) => setTimeout(done, ms));
  /** Waits for the workspace to run; false when it does not in time (or the page is gone). */
  const waitRunning = async (id: string): Promise<boolean> => {
    const until = Date.now() + START_WAIT_MS;
    while (alive && Date.now() < until) {
      await pause(START_POLL_MS);
      if (!alive) return false;
      const w = await getWorkspace(id).catch(() => null);
      if (w) listed(w);
      if (w?.run_state === "running") return true;
    }
    return false;
  };
  /** Opens the sign-in of `kind` in the sign-in workspace's terminal: makes that workspace first
   * when there is none that can reach the sign-in, and starts it when it is not running. */
  const signIn = async (kind: SigninKind) => {
    if (signinStep()) return;
    signinMessage.set("");
    signinNote.set("");
    signinKind.set(kind);
    const stop = (text: string) => {
      if (!alive) return;
      signinStep.set("");
      signinKind.set("");
      if (text) signinMessage.set(text);
    };
    try {
      let target = sourceOf();
      if (!target || !reaches(kind, target)) {
        const made = homeName(list());
        signinStep.set("Making your computer in the cloud…");
        const built = workspaceBody({ name: made, repos: [], prompt: "", loginFrom: "" });
        if ("error" in built) return stop(built.error);
        const result = await createWorkspace(built.body);
        if (!alive) return;
        if (result.workspace) {
          listed(result.workspace);
          loginFrom.set(result.workspace.workspace_id);
        }
        if (result.kind === "queued" || !result.workspace) return stop(startedNote(result));
        target = result.workspace;
        loginFrom.set(target.workspace_id);
        reads.set({ ...reads(), [target.workspace_id]: { claude: false, chatgpt: false, checked_at: null } });
      }
      if (target.run_state !== "running") {
        signinStep.set("Waking your computer…");
        const result = await startWorkspace(target.workspace_id).catch((error: unknown) => {
          // Already running since the list was read: go on.
          if (error instanceof ApiError && error.status === 409 && /already running/.test(error.message)) return null;
          throw error;
        });
        if (!alive) return;
        if (result?.workspace) listed(result.workspace);
        if (result?.kind === "queued") return stop(startedNote(result));
        const running = result === null || result.workspace?.run_state === "running";
        if (!running && !(await waitRunning(target.workspace_id))) {
          return stop(alive ? "Your computer didn't wake up in time. Try again in a minute." : "");
        }
      }
      if (!alive) return;
      pendingSignin = { id: target.workspace_id, kind };
      go({ name: "terminal", id: target.workspace_id, program: SIGNIN_PROGRAM[kind], back });
    } catch (error) {
      stop(failure(error) || "Could not start the sign-in. Try again.");
    }
  };
  /** Whether the sign-ins have been read (or could not be): nothing is still "Checking…". */
  const settled = () => loaded() && ![stateOf("claude"), stateOf("chatgpt")].includes("checking") && github() !== null;
  return {
    list, loaded, settled, reads, message, home, source, sourceOf, sources, stateOf, githubState, github, githubError, accounts, linkReady, linkOff, linkNote, connect,
    signIn, signinStep, signinKind, signinMessage, signinNote, isAlive: () => alive,
  };
}
export type SigninsOf = ReturnType<typeof useSignins>;

/** The button that signs in (or in again) to `kind`. */
export function SigninButton(props: { of: SigninsOf; kind: SigninKind; testID: string; size?: "sm" | "md" | "lg"; block?: boolean }) {
  const on = () => props.of.stateOf(props.kind) === "on";
  return (
    <Button
      testID={props.testID}
      size={props.size ?? "sm"}
      block={props.block}
      class={props.block ? undefined : "self-start"}
      variant={on() ? "ghost" : "primary"}
      label={on() ? "Sign in again" : KIND_ACTION[props.kind]}
      busy={props.of.signinKind() === props.kind && !!props.of.signinStep()}
      disabled={!!props.of.signinStep() || !props.of.loaded()}
      onPress={() => void props.of.signIn(props.kind)}
    />
  );
}

/** What a sign-in is doing, or what came of it. */
export function SigninNotes(props: { of: SigninsOf }) {
  return (
    <>
      <If when={props.of.signinStep()}>
        <View class="flex-row items-center gap-2">
          <Text testID="signin-progress" class="shrink text-body text-foreground">
            {props.of.signinStep()}
          </Text>
          <Trail />
        </View>
      </If>
      <If when={props.of.signinMessage()}>
        <Text testID="signin-message" class="text-body text-destructive">
          {props.of.signinMessage()}
        </Text>
      </If>
      <If when={props.of.signinNote()}>
        <Text testID="signin-note" class="text-body text-foreground">
          {props.of.signinNote()}
        </Text>
      </If>
    </>
  );
}

const open = (url: string | null | undefined) => {
  if (url) void openUrl(url).catch(() => {});
};

/** GitHub's accounts and what can be done with them: connect, another account, more repos. */
export function GithubActions(props: { of: SigninsOf }) {
  const s = props.of;
  return (
    <View testID="github-accounts" class="gap-2">
      <If when={githubNote()}>
        <Text testID="github-note" class="text-meta text-foreground">
          {githubNote()}
        </Text>
      </If>
      <If when={s.accounts().length > 0}>
        <View class="flex-row flex-wrap items-center gap-2">
          <Each of={s.accounts()} key={(a) => a.id}>
            {(a) => (
              <Text testID={`github-account-${a().login}`} class="rounded-sm bg-raised px-3 py-1 text-meta text-foreground">
                {a().connected ? `@${a().login}` : `@${a().login} · reconnect`}
              </Text>
            )}
          </Each>
        </View>
      </If>
      <If when={githubLine(s.github(), s.githubError())}>
        <Meta testID="github-line">{githubLine(s.github(), s.githubError())}</Meta>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <If when={s.linkReady()}>
          <Button
            testID="github-connect"
            size="sm"
            variant={s.accounts().length > 0 ? "secondary" : "primary"}
            label={s.accounts().length > 0 ? "Use another account" : "Connect GitHub"}
            onPress={s.connect}
          />
        </If>
        <If when={!!s.github()?.install_url}>
          <Button testID="github-install" size="sm" variant="ghost" label="Install on another account or org" onPress={() => open(s.github()?.install_url)} />
        </If>
        <Each of={s.github() ? partialInstallations(s.github()!) : []} key={(i) => String(i.id)}>
          {(i) => <Button testID={`github-manage-${i().owner}`} size="sm" variant="ghost" label={`Add ${i().owner} repos on GitHub`} onPress={() => open(i().manage_url)} />}
        </Each>
      </View>
      <If when={!s.linkReady() && s.linkOff()}>
        <Meta testID="github-link-off">{s.linkOff()}</Meta>
      </If>
      <If when={s.linkNote()}>
        <Text testID="github-link-message" class="text-meta text-destructive">
          {s.linkNote()}
        </Text>
      </If>
    </View>
  );
}

/** One sign-in as a row: what it is for, its state, then its actions. */
function SigninRow(props: { testID: string; title: string; detail: string; state: SigninState; children?: JSX.Element }) {
  return (
    <View testID={props.testID} class="gap-2 border-t border-border py-3 first:border-t-0">
      <View class="flex-row flex-wrap items-center gap-x-3 gap-y-1">
        <View class="min-w-40 flex-1 gap-0.5">
          <Text class="text-body font-medium text-foreground max-wide:text-input">{props.title}</Text>
          <Text class="text-row text-muted-foreground">{props.detail}</Text>
        </View>
        <View class="flex-row items-center gap-1.5">
          <StatusDot status={STATE_DOT[props.state]} label={STATE_LABEL[props.state]} />
          <Text testID={`${props.testID}-state`} accessibilityLabel={`${props.title}: ${STATE_LABEL[props.state]}`} class="text-row text-foreground">
            {STATE_LABEL[props.state]}
          </Text>
        </View>
      </View>
      {props.children}
    </View>
  );
}

/** The three sign-ins, and which workspace they come from when more than one keeps some. */
export function SigninRows(props: { of: SigninsOf }) {
  const s = props.of;
  return (
    <View testID="signins" class="gap-2">
      <View>
        <SigninRow testID="signin-claude" title="Claude" detail="Your Claude plan: Claude Code, Teumi and oh-my-pi" state={s.stateOf("claude")}>
          <SigninButton of={s} kind="claude" testID="signin-claude-go" />
        </SigninRow>
        <SigninRow testID="signin-chatgpt" title="ChatGPT" detail="Codex, and Teumi and oh-my-pi too" state={s.stateOf("chatgpt")}>
          <SigninButton of={s} kind="chatgpt" testID="signin-chatgpt-go" />
        </SigninRow>
        <SigninRow testID="signin-github" title="GitHub" detail="Your repos and pull requests" state={s.githubState()}>
          <GithubActions of={s} />
        </SigninRow>
      </View>
      <SigninNotes of={s} />
      <If when={s.sources().length > 1}>
        <View class="gap-2 pt-1">
          <Text class="text-meta font-medium text-muted-foreground">Sign-ins from</Text>
          <View testID="login-from" role="radiogroup" accessibilityLabel="Sign-ins from" class="flex-row flex-wrap gap-2">
            <Each of={s.sources()} key={(w) => w.workspace_id}>
              {(w) => (
                <Button
                  testID={`login-from-${w().workspace_id}`}
                  size="sm"
                  label={w().name}
                  variant={s.source() === w().workspace_id ? "primary" : "secondary"}
                  selected={s.source() === w().workspace_id}
                  onPress={() => draft.loginFrom.set(w().workspace_id)}
                />
              )}
            </Each>
          </View>
        </View>
      </If>
    </View>
  );
}
