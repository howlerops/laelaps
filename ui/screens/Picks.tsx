// When a task's agent asks, its model and its effort, changed while it works (step 3, piece 32). One
// quiet button at the task's foot says how it stands; it opens a panel with every choice. A choice counts
// at once and shows as chosen when the agent has taken it.

import { cleanup, computed, effect, Scroll, signal, Text, untracked, View } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Button, ButtonRow, Dialog, Icon, SectionLabel } from "../components";
import { ApiError, request } from "../hub";
import { type Pick, pickBody, picksOf, pickWords } from "../picks";

/** How long a change may take before the panel says that it has not come through. */
const WAIT_MS = 15_000;

export function Picks(props: { threadId: string; session: unknown; /** The agent can hear of a change now. */ awake: boolean; agent: string; /** Its agent asks another way only from its next turn on (Claude Code). */ atNext?: boolean }) {
  const open = signal(false);
  const note = signal("");
  /** The changes on their way, one for each choice pressed: what was pressed, and whether it is late. */
  const sent = signal<Record<string, { value: string; late: boolean }>>({});
  const timers = new Map<string, ReturnType<typeof setTimeout>>();
  cleanup(() => timers.forEach((t) => clearTimeout(t)));
  const picks = computed(() => picksOf(props.session));
  const settle = (id: string) => {
    clearTimeout(timers.get(id));
    timers.delete(id);
    const { [id]: _gone, ...rest } = untracked(sent);
    sent.set(rest);
  };
  // The state says it: the change is through, whoever made it.
  effect(() => {
    const on = sent();
    const through = picks().filter((pick) => on[pick.id]?.value === pick.now);
    if (through.length > 0) {
      untracked(() => {
        for (const pick of through) settle(pick.id);
        if (Object.keys(sent()).length === 0) note.set("");
      });
    }
  });
  // Jan 1 (live run): a press while another change was on its way was dropped, so picking the mode,
  // the model and the effort one after another kept the old model. Every press now goes, one after
  // another in the order pressed; a later press on the same choice replaces one not sent yet.
  let tail: Promise<void> = Promise.resolve();
  const post = async (id: string, value: string) => {
    if (untracked(sent)[id]?.value !== value) return;
    try {
      await request("POST", `/v1/threads/${encodeURIComponent(props.threadId)}/session`, { body: pickBody(id, value), key: true });
    } catch (error) {
      if (untracked(sent)[id]?.value === value) settle(id);
      note.set(
        error instanceof ApiError && error.status === 403 ? "Only the person whose task this is can change it."
        : error instanceof ApiError ? `That didn't change (${error.status}). Try again.`
        : "No connection, so nothing changed. Try again.",
      );
      return;
    }
    if (untracked(sent)[id]?.value !== value) return;
    if (!props.awake) note.set("It changes when the task's computer is awake again.");
    clearTimeout(timers.get(id));
    timers.set(
      id,
      setTimeout(() => {
        const on = untracked(sent)[id];
        if (!on || on.value !== value) return;
        sent.set({ ...untracked(sent), [id]: { ...on, late: true } });
        note.set(props.awake ? `${props.agent} hasn't taken it yet, so what it had still counts.` : "It changes when the task's computer is awake again.");
      }, WAIT_MS),
    );
  };
  const choose = (pick: Pick, value: string) => {
    const on = untracked(sent)[pick.id];
    if (on?.value === value && !on.late) return;
    if (value === pick.now) {
      // Back to what it has: nothing to wait for, but a change still on its way is taken back.
      if (on) {
        settle(pick.id);
        tail = tail.then(() => request("POST", `/v1/threads/${encodeURIComponent(props.threadId)}/session`, { body: pickBody(pick.id, value), key: true }).then(() => undefined, () => undefined));
      }
      note.set("");
      return;
    }
    clearTimeout(timers.get(pick.id));
    sent.set({ ...untracked(sent), [pick.id]: { value, late: false } });
    note.set("");
    tail = tail.then(() => post(pick.id, value));
  };
  return (
    <If when={picks().length > 0}>
      <BaseButton
        testID="picks"
        accessibilityLabel={`${pickWords(picks())}. Change when it asks, its model or its effort`}
        onPress={() => {
          note.set("");
          open.set(true);
        }}
        class="h-8 max-wide:h-11 shrink flex-row items-center gap-1 rounded-sm px-2 hover:bg-accent focus-visible:outline-2 focus-visible:outline-ring"
      >
        <Text class="shrink text-row text-muted-foreground truncate">{pickWords(picks())}</Text>
        <Icon name="chevron-down" tone="muted-foreground" class="size-3" />
      </BaseButton>
      <Dialog open={open()} onClose={() => open.set(false)} title="How this task works" testID="picks-dialog">
        <Scroll class="max-h-[420px]">
          <View class="gap-5 pb-1">
            <Each of={picks()} key={(pick) => pick.id}>
              {(pick) => (
                <View testID={`pick-${pick().id}`} role="radiogroup" accessibilityLabel={pick().title} class="gap-1">
                  <SectionLabel>{pick().title}</SectionLabel>
                  <Each of={pick().choices} key={(choice) => choice.id}>
                    {(choice) => {
                      const chosen = () => pick().now === choice().id;
                      const going = () => sent()[pick().id]?.value === choice().id;
                      return (
                        <BaseButton
                          testID={`pick-${pick().id}-${choice().id}`}
                          role="radio"
                          accessibilityLabel={choice().name}
                          accessibilityState={{ selected: chosen(), busy: going() }}
                          onPress={() => choose(pick(), choice().id)}
                          class="min-h-9 max-wide:min-h-11 flex-row items-start gap-2 rounded-md px-2 py-1.5 hover:bg-accent focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-ring"
                        >
                          <View class="w-4 items-center pt-0.5">
                            <If when={chosen()}>
                              <Text class="text-row text-primary">●</Text>
                            </If>
                          </View>
                          <View class="flex-1">
                            <Text class={chosen() ? "text-body font-medium text-foreground" : "text-body text-foreground"}>{choice().name}</Text>
                            <If when={!!choice().about}>
                              <Text class="text-meta text-muted-foreground">{choice().about}</Text>
                            </If>
                          </View>
                          <If when={going()}>
                            <Text class="pt-0.5 text-meta text-muted-foreground">{sent()[pick().id]?.late ? "Waiting" : "Changing…"}</Text>
                          </If>
                        </BaseButton>
                      );
                    }}
                  </Each>
                </View>
              )}
            </Each>
          </View>
        </Scroll>
        <If when={props.atNext}>
          <Text testID="picks-next" class="text-row text-muted-foreground">{`${props.agent} may finish what it is doing now the way it began.`}</Text>
        </If>
        <If when={note()}>
          <Text testID="picks-note" class="text-row text-muted-foreground">{note()}</Text>
        </If>
        <ButtonRow class="justify-end">
          <Button testID="picks-done" label="Done" onPress={() => open.set(false)} />
        </ButtonRow>
      </Dialog>
    </If>
  );
}
