// A task on its way (M7-012e): the page Start opens at once, from the home's box or from New task,
// while its files go up, the hub makes the task's cloud copy, copies the sign-ins in and starts the
// agent. It reads like the task's own page (the words, then the steps) and turns into it as soon as the
// hub answers. If the start fails, New task comes back with the form as it was and the reason above
// Start. A person who went on to another page is left there: the home's box says the same.

import { cleanup, signal, Storage, Text, View } from "nsh";
import { lasted } from "../progress";
import { Button, PaneBody, PaneHeader, Transcript } from "../components";
import { agentLabel, createWorkspace, DEFAULT_AGENT, startedNote, type WorkspaceBody } from "../hub";
import { go, LAST_LOGIN_KEY, page, refresh, refreshCloud, workspaceNote } from "../store";
import { draft, formOf, keepLastTask, type Launching, launchError, launching, nameFrom, resetForm } from "./draft";
import { GettingReady } from "./Session";

/** How long a start may take here before the page says it is slow (M7-018). */
export const START_LIMIT_MS = 45_000;
/** How long the files may take to go up before the start gives them back. */
const UPLOAD_LIMIT_MS = 180_000;

/** A start that can't go on, with why in words for the person. */
export class StartProblem extends Error {}

/** Starts the form's task and shows its page at once: waits for its files, makes the request with
 * `build` (which may say what it is on) and sends the create; `onFail` reads the hub's refusal. */
export async function launch(build: (on: (step: Launching["step"]) => void) => WorkspaceBody | Promise<WorkspaceBody>, onFail: (error: unknown) => string): Promise<void> {
  // A second tap while one start is on its way makes no second task (M7-018).
  if (launching()) return;
  launchError.set("");
  // The form stays for the way back; it is cleared once the task is there.
  const form = formOf();
  const at = Date.now();
  const files = draft.files.list().map((f) => f.name);
  launching.set({ prompt: form.prompt.trim(), files, agent: form.agent || DEFAULT_AGENT, title: form.name.trim() || nameFrom(form.prompt), at, step: draft.files.uploading() ? "files" : "copy" });
  /** Still this start: the person may have gone back to change it. */
  const mine = () => launching()?.at === at;
  const watched = () => page().name === "starting";
  const on = (step: Launching["step"]) => {
    if (mine()) launching.set({ ...launching()!, step });
  };
  go({ name: "starting" });
  const back = (text: string) => {
    if (!mine()) return;
    const here = watched();
    launchError.set(text);
    launching.set(null);
    if (!here) return;
    go({ name: "new-workspace" });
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
    const body = await build(on);
    if (!mine()) return;
    if (body.task && files.length > 0) body.task.files = draft.files.ready();
    on("copy");
    const result = await createWorkspace(body);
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

export function Starting() {
  const task = () => launching();
  const now = signal(Date.now());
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
        <If when={task()}>
          <If when={!unsent()}>
            <GettingReady awake={false} connected={false} agent={agentLabel(task()?.agent ?? DEFAULT_AGENT)} />
          </If>
          <Text testID="starting-time" class={took() > START_LIMIT_MS ? "text-row text-attention" : "text-meta text-muted-foreground"}>
            {took() > START_LIMIT_MS
              ? `${doing()} is taking longer than usual (${lasted(took())}). It keeps going, and the task opens when it's ready.`
              : `${doing()} · ${lasted(took())}`}
          </Text>
          <If when={unsent()}>
            <Button
              testID="starting-change"
              size="sm"
              label="Go back and change it"
              class="self-start"
              onPress={() => {
                launching.set(null);
                            go({ name: "new-workspace" });
              }}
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
