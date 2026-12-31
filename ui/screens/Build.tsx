// "Build it" on an idea (APP-002): saves the page and the newest sketch as a brief and starts a cloud
// task from it, on the page every task starts on (Starting.tsx), which asks for the repo and for a
// sign-in when they are missing. Under the sketches stand the builds there were: each with its task and
// the pull requests that came of it.

import { openUrl, signal, Storage, Text, View } from "nsh";
import { Button, isWide, Meta, RowButton, SectionLabel } from "../components";
import { openApp } from "../apps";
import { type Build, listBuilds, saveBrief } from "../builds";
import { ApiError } from "../hub";
import { ago, ideaFailure, whoOf } from "../ideas";
import { cloud, go } from "../store";
import { type AgentId } from "../hub";
import { buildError, draft, freeName, lastTask, launching, nameFrom, setAside } from "./draft";
import { pickRepo, startTask } from "./TaskBox";

/** The idea whose brief is being saved now. */
const saving = signal("");
export const building = (idea: string) => saving() === idea;

/** The Claude models an app can be built with, Teumi's own choice first (APP-007). Its names are Teumi's
 * (`/model`): one it no longer has is left out by the task, which then says what it runs on. */
export const BUILD_MODELS = [
  { id: "claude-opus-5-6", name: "Opus 5.6", about: "Teumi's own choice" },
  { id: "claude-sonnet-5-6", name: "Sonnet 5.6", about: "about half the cost" },
] as const;
const MODEL_KEY = "laelaps.build.model";
const model = signal<string>(BUILD_MODELS[0].id);
void Storage.getItem(MODEL_KEY)
  .then((kept) => BUILD_MODELS.some((m) => m.id === kept) && model.set(kept!))
  .catch(() => {});
/** Only Teumi's names are known here: another agent keeps its own model. */
const picksModel = (agent: AgentId) => agent === "teumi";

/** What a build runs on, said before the press and changed with one. */
export function BuildModel() {
  const pick = (id: string) => {
    model.set(id);
    void Storage.setItem(MODEL_KEY, id).catch(() => {});
  };
  return (
    <If when={picksModel(lastTask().agent)}>
      <View testID="build-model" accessibilityLabel="The Claude model that builds the app" class="flex-row flex-wrap items-center gap-2">
        <Meta>On your Claude plan, built with:</Meta>
        <Each of={[...BUILD_MODELS]} key={(m) => m.id}>
          {(m) => (
            <RowButton
              testID={`build-model-${m().id}`}
              action="build-with"
              about={m().name}
              accessibilityLabel={`Build with ${m().name}, ${m().about}${model() === m().id ? ". Chosen" : ""}`}
              onPress={() => pick(m().id)}
              class={`h-8 max-wide:h-11 flex-row items-center gap-1.5 rounded-sm border px-2.5 ${model() === m().id ? "border-primary bg-accent" : "border-border hover:bg-accent"}`}
            >
              <Text class="text-row text-primary">{model() === m().id ? "●" : "○"}</Text>
              <Text class="text-row text-foreground">{m().name}</Text>
              <Text class="text-meta text-muted-foreground">{m().about}</Text>
            </RowButton>
          )}
        </Each>
      </View>
    </If>
  );
}

/** Starts a build of the idea as it is now. */
export async function build(idea: string): Promise<void> {
  if (launching()) return go({ name: "starting" });
  if (saving()) return;
  saving.set(idea);
  buildError.set(null);
  try {
    const [brief, before] = await Promise.all([saveBrief(idea), listBuilds(idea).catch(() => [] as Build[])]);
    // What somebody typed in the home's box waits until this task has started.
    setAside();
    draft.name.set(freeName(nameFrom(`build ${brief.title}`), cloud()));
    draft.prompt.set(brief.prompt);
    draft.build.set({ idea, number: brief.number, title: brief.title, ...(picksModel(draft.agent()) ? { model: model() } : {}) });
    // The app goes where it went before. The first time, the task's page asks.
    const repo = before.find((b) => b.repos.length > 0)?.repos[0];
    if (repo) pickRepo(repo);
    void draft.files.add(
      brief.files.map((f) => {
        const file = new Blob([f.text], { type: f.mime_type });
        return { name: f.name, type: f.mime_type, size: file.size, file };
      }),
    );
    startTask((why) => buildError.set({ idea, why }));
  } catch (error) {
    const why = error instanceof ApiError && error.code === "nothing_to_build" ? "Write the page first, or have Teumi draft it. There is nothing to build from yet." : ideaFailure(error).replace(" Your words are kept on this device.", " Try again in a moment.");
    buildError.set({ idea, why });
  }
  saving.set("");
}

export function Builds(props: { idea: string; builds: Build[] }) {
  const why = () => (buildError()?.idea === props.idea ? buildError()!.why : "");
  return (
    <>
      <If when={building(props.idea)}>
        <Meta testID="build-saving">Saving the brief…</Meta>
      </If>
      <If when={!!why()}>
        <View testID="build-failed" class="gap-1 rounded-md border-2 border-attention p-4">
          <Text class="text-body font-semibold text-foreground max-wide:text-input">The build didn't start</Text>
          <Text class="text-row leading-[1.45] text-muted-foreground">{why()}</Text>
        </View>
      </If>
      <If when={props.builds.length > 0}>
        <View testID="idea-builds" class="gap-3 border-t border-border pt-5">
          <SectionLabel>{`Builds · ${props.builds.length}`}</SectionLabel>
          <Each of={props.builds} key={(b) => String(b.number)}>
            {(b) => <Row build={b()} />}
          </Each>
        </View>
      </If>
    </>
  );
}

function Row(props: { build: Build }) {
  const size = () => (isWide() ? "sm" : "md");
  const note = signal("");
  const busy = signal(false);
  const openIt = async (id: string) => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    note.set(await openApp(id));
    busy.set(false);
  };
  const open = (url: string) => void openUrl(url).catch(() => note.set("Couldn't open it. It's in the task, too."));
  return (
    <View testID={`build-${props.build.number}`} class="gap-2 rounded-md bg-card p-4">
      <View class="gap-0.5">
        <Text class="text-body font-medium text-foreground max-wide:text-input">{`Build ${props.build.number}`}</Text>
        <Meta>{`From version ${props.build.version} of the page · by ${whoOf(props.build.by)}, ${ago(props.build.created_at_ms)}`}</Meta>
      </View>
      <Text class="text-row leading-[1.45] text-muted-foreground">
        {props.build.app ? "You can try it before anything goes live. Say in the task what you'd change." : props.build.pulls.length > 0 ? "Its code is ready to look at. Say in the task what you'd change." : props.build.repos.length > 0 ? "Its code comes as a pull request." : "It has no repo, so its code stays in the task."}
      </Text>
      <View class="flex-row flex-wrap items-center gap-2">
        <If when={!!props.build.app}>
          <Button testID={`build-app-${props.build.number}`} action="open-app" about={`build ${props.build.number}`} variant="primary" size={size()} label="Open the app" disabled={busy()} onPress={() => void openIt(props.build.app!)} />
        </If>
        <Button testID={`build-open-${props.build.number}`} action="open-build" about={`build ${props.build.number}`} variant={props.build.app ? "secondary" : "primary"} size={size()} label="Open the task" onPress={() => go({ name: "thread", id: props.build.thread_id ?? "" })} />
        <Each of={props.build.pulls} key={(p) => p.url}>
          {(p) => <Button testID={`build-pull-${p().number}`} action="open-build-pull" about={`${p().repo} #${p().number}`} size={size()} label={`Pull request #${p().number}`} onPress={() => open(p().url)} />}
        </Each>
      </View>
      <If when={note()}>
        <Meta>{note()}</Meta>
      </If>
    </View>
  );
}
