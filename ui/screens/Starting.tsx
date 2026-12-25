// A task on its way (M7-012e): the page Start opens at once, while the hub makes the task's cloud copy,
// copies the sign-ins in and starts the agent. It reads like the task's own page (the words, then the
// steps) and turns into it as soon as the hub answers. If the start fails, New task comes back with
// the form as it was and the reason above Start.

import { signal, Storage, Text, View } from "nsh";
import { PaneBody, PaneHeader, Transcript } from "../components";
import { agentLabel, type AgentId, createWorkspace, startedNote, type WorkspaceBody } from "../hub";
import { go, LAST_LOGIN_KEY, refresh, refreshCloud, workspaceNote } from "../store";
import { formOf, keepForm, keepLastTask, resetForm } from "./draft";
import { GettingReady } from "./Session";

/** The task being started: its words and agent, for the page, and the reason when it failed. */
export const launching = signal<{ prompt: string; agent: AgentId; title: string } | null>(null);
/** Why the last start did not go through, for New task to show above Start. */
export const launchError = signal("");

/** Sends the create and shows the task's page at once; `onFail` reads the hub's refusal. */
export async function launch(body: WorkspaceBody, onFail: (error: unknown) => string): Promise<void> {
  launchError.set("");
  launching.set({ prompt: body.task?.prompt ?? "", agent: (body.task?.agent ?? "teumi") as AgentId, title: body.name });
  // The form stays for the way back; it is cleared once the task is there.
  const form = formOf();
  keepForm();
  go({ name: "starting" });
  const back = (text: string) => {
    launchError.set(text);
    launching.set(null);
    keepForm();
    go({ name: "new-workspace" });
  };
  try {
    const result = await createWorkspace(body);
    if (body.login_from) void Storage.setItem(LAST_LOGIN_KEY, body.login_from).catch(() => {});
    const id = result.workspace?.workspace_id;
    if (!id) return back(startedNote(result));
    keepLastTask(form);
    resetForm();
    launching.set(null);
    const thread = result.kind === "started" && !result.launch_error ? (result.thread_id ?? "") : "";
    if (thread) {
      // The task's row comes with the next list; the page fills it in when it lands.
      await Promise.all([refresh(), refreshCloud()]);
      go({ name: "thread", id: thread });
      return;
    }
    workspaceNote.set({ id, text: startedNote(result) });
    go({ name: "workspace", id });
  } catch (error) {
    back(onFail(error) || "Couldn't start the task. Try again.");
  }
}

export function Starting() {
  const task = () => launching();
  const items = () => {
    const words = task()?.prompt ?? "";
    return words ? [{ id: "starting", key: "starting", kind: "user", seq: 0, text: words }] : [];
  };
  return (
    <View testID="starting-page" class="flex-1">
      <PaneHeader title={task()?.title || "New task"} onBack={() => go({ name: "home" })} />
      <PaneBody measure="list">
        <Transcript items={items()} running={false} agent={agentLabel(task()?.agent ?? "teumi")} />
        <If when={task()}>
          <GettingReady awake={false} connected={false} agent={agentLabel(task()?.agent ?? "teumi")} />
        </If>
        <If when={!task()}>
          <Text class="text-body text-muted-foreground">Nothing is starting now.</Text>
        </If>
      </PaneBody>
    </View>
  );
}
