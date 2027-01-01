// A task on its way (M7-012e): the page Start opens at once, from the home's box or from New task,
// while its files go up, the hub makes the task's cloud copy, copies the sign-ins in and starts the
// agent. It reads like the task's own page (the words, then the steps) and turns into it as soon as the
// hub answers. When something is missing, a repo or a sign-in, it asks for that one thing and goes on by
// itself. If the start fails, the box or the form it came from is back as it was, with the reason. A person
// who went on to another page is left there: the home's box says the same.

import { cleanup, effect, signal, Storage, Text, untracked, View } from "nsh";
import { titleFrom } from "../detours";
import { lasted } from "../progress";
import { sentence } from "../pulls";
import { makeRepo } from "../repos";
import { Button, isWide, Meta, PaneBody, PaneHeader, Trail, Transcript } from "../components";
import { type AgentId, agentLabel, agentSignins, ApiError, createWorkspace, DEFAULT_AGENT, type SigninKind, startedNote, type WorkspaceBody } from "../hub";
import { go, LAST_LOGIN_KEY, page, refresh, refreshCloud, workspaceNote } from "../store";
import { buildError, draft, formOf, keepLastTask, type Launching, launchError, launching, nameFrom, resetForm } from "./draft";
import { startedEarly } from "./early";
import { KIND_NAME, SigninButton, SigninNotes, useSignins } from "./signins";
import { makesIn, pickRepo, readReach, repos } from "./TaskBox";
import { GettingReady } from "./Session";

/** How long a start may take here before the page says it is slow (M7-018). */
export const START_LIMIT_MS = 45_000;
/** How long the files may take to go up before the start gives them back. */
const UPLOAD_LIMIT_MS = 180_000;

/** A start that can't go on, with why in words for the person. */
export class StartProblem extends Error {}

/** Starts the form's task and shows its page at once: waits for its files, makes the request with
 * `build` (which may say what it is on, and `ask` the person for what is missing) and sends the create;
 * `onFail` reads the hub's refusal, which is said on `from`, the page it was started on. */
export async function launch(
  build: (on: (step: Launching["step"]) => void, ask: (what: NonNullable<Launching["asks"]>) => Promise<void>) => WorkspaceBody | Promise<WorkspaceBody>,
  onFail: (error: unknown) => string,
  from: "home" | "new-workspace" = "new-workspace",
): Promise<void> {
  // A second tap while one start is on its way makes no second task (M7-018).
  if (launching()) return;
  launchError.set("");
  // The form stays for the way back; it is cleared once the task is there.
  let form = formOf();
  const at = Date.now();
  const files = draft.files.list().map((f) => f.name);
  launching.set({ prompt: form.prompt.trim(), files, agent: form.agent || DEFAULT_AGENT, title: form.name.trim() || titleFrom(form.prompt) || nameFrom(form.prompt), at, step: draft.files.uploading() ? "files" : "copy" });
  /** Still this start: the person may have gone back to change it. */
  const mine = () => launching()?.at === at;
  const watched = () => page().name === "starting";
  const on = (step: Launching["step"]) => {
    if (mine()) launching.set({ ...launching()!, step });
  };
  const ask = (asks: NonNullable<Launching["asks"]>) =>
    new Promise<void>((done) => {
      if (mine()) launching.set({ ...launching()!, asks, answer: done });
    }).then(() => {
      if (!mine()) return;
      const { asks: _asks, answer: _answer, ...on } = launching()!;
      launching.set(on);
    });
  go({ name: "starting" });
  const back = (text: string) => {
    if (!mine()) return;
    const here = watched();
    const of = from === "home" ? draft.build() : null;
    launching.set(null);
    if (of) {
      buildError.set({ idea: of.idea, why: text });
      resetForm();
    } else launchError.set(text);
    if (!here) return;
    go(of ? { name: "idea", id: of.idea } : { name: from });
  };
  try {
    if (files.length > 0) {
      let timer: ReturnType<typeof setTimeout> | undefined;
      await Promise.race([draft.files.settled(), new Promise<void>((done) => (timer = setTimeout(done, UPLOAD_LIMIT_MS)))]);
      clearTimeout(timer);
      if (!mine()) return;
      if (draft.files.uploading()) return back("Your files are taking too long to upload. Try again, or remove them.");
      const failed = draft.files.failed()[0];
      if (failed) return back(`${failed.name} didn't upload. Remove it or attach it again.`);
    }
    const body = await build(on, ask);
    if (!mine()) return;
    form = formOf();
    if (body.task && files.length > 0) body.task.files = draft.files.ready();
    on("copy");
    const result = await createWorkspace(body);
    startedEarly();
    if (body.login_from) void Storage.setItem(LAST_LOGIN_KEY, body.login_from).catch(() => {});
    const id = result.workspace?.workspace_id;
    if (!id) return back(startedNote(result));
    keepLastTask(form);
    resetForm();
    const thread = result.kind === "started" && !result.launch_error ? (result.thread_id ?? "") : "";
    if (thread) {
      // The task's row comes with the next list; the page fills it in when it lands.
      await Promise.all([refresh(), refreshCloud()]);
      if (watched()) go({ name: "thread", id: thread });
    } else {
      workspaceNote.set({ id, text: startedNote(result) });
      if (watched()) go({ name: "workspace", id });
      else void refreshCloud();
    }
    launching.set(null);
  } catch (error) {
    back((error instanceof StartProblem ? error.message : onFail(error)) || "Couldn't start the task. Try again.");
  }
}

/** Takes back a start that nothing was sent of yet: to the box, which has its words still, or to the
 * idea it was going to build. */
function takeBack(): void {
  const of = draft.build();
  launching.set(null);
  if (of) resetForm();
  go(of ? { name: "idea", id: of.idea } : { name: "home" });
}

/** The one question before a first task: a press answers it, and the task goes on. An app can have a new
 * repo of its own, made here (APP-006). */
function WhichRepo(props: { onPick: (repo: string) => void }) {
  const making = signal("");
  const note = signal("");
  let alive = true;
  cleanup(() => (alive = false));
  readReach();
  const make = async (owner: string) => {
    if (making()) return;
    making.set(owner);
    note.set("");
    try {
      const made = await makeRepo(owner, draft.build()?.title || launching()?.title || "App");
      if (!alive) return;
      if (made.push) return props.onPick(made.repo);
      note.set(`${made.repo} is there, but your GitHub account can't work on it yet. Ask an owner of ${owner} to give you access to it, then pick it here.`);
    } catch (error) {
      if (!alive) return;
      note.set(error instanceof ApiError && error.status === 409 ? sentence(error.message) : "GitHub didn't make it. Try again in a moment, or pick another one.");
    }
    making.set("");
  };
  return (
    <View testID="starting-repo" class="gap-3 rounded-md border-2 border-attention p-4">
      <Text class="text-body font-semibold text-foreground max-wide:text-input">{draft.build() ? "Which repo should the app's code go in?" : "Which repo is this about?"}</Text>
      <View class="flex-row flex-wrap gap-2">
        <If when={!!draft.build()}>
          <Each of={makesIn()} key={(o) => o}>
            {(o) => <Button testID={`starting-repo-new-${o()}`} variant="primary" size={isWide() ? "sm" : "md"} label={makesIn().length > 1 ? `A new private one in ${o()}` : "A new private one"} busy={making() === o()} disabled={!!making()} onPress={() => void make(o())} />}
          </Each>
        </If>
        <Each of={repos()} key={(r) => r}>
          {(r) => <Button testID={`starting-repo-${r().replace("/", "-")}`} size={isWide() ? "sm" : "md"} label={r()} onPress={() => props.onPick(r())} />}
        </Each>
        <Button testID="starting-repo-none" size={isWide() ? "sm" : "md"} label={draft.build() ? "None for now" : "None, start from scratch"} onPress={() => props.onPick("")} />
        <Button testID="starting-repo-other" variant="ghost" size={isWide() ? "sm" : "md"} label="Another one…" onPress={() => (launching.set(null), go({ name: "new-workspace" }))} />
      </View>
      <If when={!!note()}>
        <Text testID="starting-repo-note" class="text-row leading-[1.45] text-destructive">{note()}</Text>
      </If>
    </View>
  );
}

/** A sign-in that is missing: made here, or found meanwhile, the task goes on with it. */
function NeedsSignin(props: { agent: AgentId; onReady: (from: string) => void }) {
  const s = useSignins("starting");
  const kinds = () => agentSignins(props.agent);
  const first = (): SigninKind => (kinds().includes("claude") ? "claude" : kinds()[0]!);
  const checking = () => kinds().some((kind) => s.stateOf(kind) === "checking");
  effect(() => {
    const from = kinds().some((kind) => s.stateOf(kind) === "on") ? s.source() : "";
    if (from) untracked(() => props.onReady(from));
  });
  return (
    <View testID="starting-signin" class="gap-3 rounded-md border-2 border-attention p-4">
      <View class="gap-1">
        <Text class="text-body font-semibold text-foreground max-wide:text-input">{`${agentLabel(props.agent)} needs your ${kinds().map((kind) => KIND_NAME[kind]).join(" or ")} sign-in`}</Text>
        <Text class="text-row leading-[1.45] text-muted-foreground">You sign in once. This task starts right after, and every one after it starts signed in.</Text>
      </View>
      <If when={checking()}>
        <Meta>Checking your sign-ins…</Meta>
      </If>
      <If when={!checking()}>{() => <SigninButton of={s} kind={first()} testID="starting-signin-go" size={isWide() ? "sm" : "md"} />}</If>
      <SigninNotes of={s} />
    </View>
  );
}

export function Starting() {
  const task = () => launching();
  const now = signal(Date.now());
  // Left while it asks something, for anything but the sign-in: nothing goes on by itself later. The box
  // has the words still.
  cleanup(() => {
    if (untracked(launching)?.asks && !["starting", "terminal"].includes(untracked(page).name)) {
      launching.set(null);
      if (untracked(draft.build)) resetForm();
    }
  });
  const clock = setInterval(() => now.set(Date.now()), 1000);
  cleanup(() => clearInterval(clock));
  const took = () => now() - (task()?.at ?? now());
  const items = () => {
    const words = task()?.prompt ?? "";
    return words ? [{ id: "starting", key: "starting", kind: "user", seq: 0, text: words, files: task()?.files ?? [] }] : [];
  };
  /** What it is on, in words. Until its copy is being made, nothing has been sent. */
  const unsent = () => !!task() && task()!.step !== "copy";
  const doing = () => {
    const step = task()?.step;
    if (step === "files") return task()!.files.length === 1 ? "Uploading your file" : "Uploading your files";
    return step === "signin" ? "Checking your sign-ins" : "Making its copy";
  };
  return (
    <View testID="starting-page" class="flex-1">
      <PaneHeader title={task()?.title || "New task"} onBack={() => go({ name: "home" })} />
      <PaneBody measure="list">
        <Transcript items={items()} running={false} agent={agentLabel(task()?.agent ?? DEFAULT_AGENT)} />
        <If when={task()?.asks === "repo"}>
          <WhichRepo onPick={(repo) => (pickRepo(repo), task()?.answer?.())} />
        </If>
        <If when={task()?.asks === "signin"}>
          <NeedsSignin agent={task()?.agent ?? DEFAULT_AGENT} onReady={(from) => (draft.loginFrom.set(from), task()?.answer?.())} />
        </If>
        <If when={!!task()?.asks}>
          <Button testID="starting-change" size="sm" variant="ghost" label={draft.build() ? "Back to the idea" : "Change what I wrote"} class="self-start" onPress={takeBack} />
        </If>
        <If when={!!task() && !task()!.asks}>
          <If when={!unsent()}>
            <GettingReady awake={false} connected={false} agent={agentLabel(task()?.agent ?? DEFAULT_AGENT)} />
          </If>
          <View class="flex-row items-center gap-2">
            <Text testID="starting-time" class={took() > START_LIMIT_MS ? "shrink text-row text-attention" : "shrink text-meta text-muted-foreground"}>
              {took() > START_LIMIT_MS
                ? `${doing()} is taking longer than usual (${lasted(took())}). It keeps going, and the task opens when it's ready.`
                : `${doing()} · ${lasted(took())}`}
            </Text>
            {/* Once its copy is being made, the steps above have the trail. */}
            <If when={unsent() && took() <= START_LIMIT_MS}>
              <Trail />
            </If>
          </View>
          <If when={unsent()}>
            <Button
              testID="starting-change"
              size="sm"
              label={draft.build() ? "Back to the idea" : "Go back and change it"}
              class="self-start"
              onPress={takeBack}
            />
          </If>
        </If>
        <If when={!task()}>
          <Text class="text-body text-muted-foreground">Nothing is starting now.</Text>
        </If>
      </PaneBody>
    </View>
  );
}
