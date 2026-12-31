// The pull requests a task opened, in its conversation (APP-005): how each one stands, and "Merge it", so
// that nobody has to go to GitHub for it. Without an answer from GitHub each is its name and the way there.

import { cleanup, effect, signal, Text, untracked, View } from "nsh";
import { Button } from "../components";
import type { ThreadLink } from "../hub";
import { listPulls, mergeFailure, mergePull, type Pull, standing } from "../pulls";

/** How often they are looked for while checks run. */
const LOOK_MS = 15_000;

export function PullCards(props: { thread: string; links: ThreadLink[]; running: boolean; onOpen: (link: ThreadLink) => void }) {
  const pulls = signal<Pull[]>([]);
  let alive = true;
  cleanup(() => (alive = false));
  const look = () =>
    void listPulls(props.thread).then(
      (found) => {
        if (alive && JSON.stringify(found) !== JSON.stringify(untracked(pulls))) pulls.set(found);
      },
      // A hub without them, or one that can't be reached now: what is here stays.
      () => {},
    );
  // On opening, when a pull request comes, and each time a run ends.
  effect(() => {
    if (props.links.length > 0 && !props.running) look();
  });
  effect(() => {
    if (props.running || !pulls().some((p) => p.state === "open" && p.checks === "running")) return;
    const timer = setInterval(look, LOOK_MS);
    cleanup(() => clearInterval(timer));
  });
  const of = (link: ThreadLink) => pulls().find((p) => p.number === link.number && p.repo.toLowerCase() === (link.repo ?? "").toLowerCase());
  const changed = (now: Pull) => pulls.set(pulls().map((p) => (p.number === now.number && p.repo === now.repo ? now : p)));
  return (
    <Each of={props.links} key={(l) => l.url}>
      {(l) => <PullCard thread={props.thread} link={l()} pull={of(l())} running={props.running} onOpen={() => props.onOpen(l())} onLook={look} onChange={changed} />}
    </Each>
  );
}

function PullCard(props: { thread: string; link: ThreadLink; pull: Pull | undefined; running: boolean; onOpen: () => void; onLook: () => void; onChange: (pull: Pull) => void }) {
  const asking = signal(false);
  const busy = signal(false);
  const note = signal("");
  let alive = true;
  cleanup(() => (alive = false));
  const id = () => props.link.number ?? props.link.url;
  const name = () => (props.link.number ? `Pull request #${props.link.number}` : "Pull request");
  const line = () => standing(props.pull, props.running);
  const files = () => (props.pull?.files ? ` · ${props.pull.files} ${props.pull.files === 1 ? "file" : "files"} changed` : "");
  const mergeable = () => !!props.pull?.can_merge && !props.running;
  const merge = async () => {
    if (busy() || !props.pull) return;
    busy.set(true);
    note.set("");
    try {
      const now = await mergePull(props.thread, props.pull);
      if (alive) props.onChange(now);
    } catch (error) {
      if (!alive) return;
      note.set(mergeFailure(error));
      props.onLook();
    }
    asking.set(false);
    busy.set(false);
  };
  return (
    <View testID={`pr-${id()}`} class="gap-3 rounded-md bg-raised py-3 pl-4 pr-3">
      <View class="flex-row items-center gap-3 max-wide:flex-col max-wide:items-start">
        <View class="flex-1 gap-0.5">
          <Text class="text-body font-medium text-foreground max-wide:text-input">{name()}</Text>
          <Text class="text-row text-muted-foreground truncate">{`${props.link.repo ?? props.link.url}${files()}`}</Text>
          <If when={!!line()}>
            <Text testID={`pr-line-${id()}`} class="text-row leading-[1.45] text-muted-foreground">
              {line()}
            </Text>
          </If>
        </View>
        <View class="flex-row flex-wrap items-center gap-2">
        <If when={mergeable() && !asking()}>
          <Button
            testID={`pr-merge-${id()}`}
            variant="primary"
            size="sm"
            label="Merge it"
            onPress={() => {
              note.set("");
              asking.set(true);
            }}
          />
        </If>
        <Button testID={`pr-open-${id()}`} variant={mergeable() || props.pull?.state === "merged" ? "ghost" : "primary"} size="sm" label={mergeable() || props.pull?.state === "merged" ? "See it on GitHub" : "Review on GitHub"} onPress={props.onOpen} />
        </View>
      </View>
      <If when={asking()}>
        <View testID={`pr-ask-${id()}`} class="gap-2">
          <Text class="text-row leading-[1.45] text-foreground">{`Merge it into ${props.link.repo ?? "the repo"}? This task's code becomes part of it, under your name on GitHub. If the repo goes live by itself from there, so does this.`}</Text>
          <View class="flex-row flex-wrap items-center gap-2">
            <Button testID={`pr-yes-${id()}`} variant="primary" size="sm" label="Merge it" busy={busy()} disabled={busy()} onPress={() => void merge()} />
            <Button testID={`pr-no-${id()}`} variant="ghost" size="sm" label="Not now" disabled={busy()} onPress={() => asking.set(false)} />
          </View>
        </View>
      </If>
      <If when={!!note()}>
        <Text testID={`pr-note-${id()}`} class="text-row leading-[1.45] text-destructive">
          {note()}
        </Text>
      </If>
    </View>
  );
}
