// "Recently deleted" (standard §7): one quiet line under a list, there only while something can still be
// brought back. It opens to a row for each, with Bring back, and Delete now for who does not want to
// wait. The ideas and the files of an idea both use it.

import { effect, signal, Text, untracked, View } from "nsh";
import { Button, ButtonRow, Dialog, isWide, Meta } from "../components";
import { ago, nameOf } from "../ideas";
import { type Gone, howLong, trashFailure } from "../trash";

export function Trash(props: {
  /** "idea" or "file". */
  what: string;
  gone: Gone[];
  onRestore: (id: string) => Promise<unknown>;
  onDelete: (id: string) => Promise<unknown>;
  /** After either: reads the lists again. */
  onChanged: () => Promise<unknown>;
}) {
  const open = signal(false);
  const asking = signal<Gone | null>(null);
  const busy = signal(false);
  const note = signal("");
  const run = async (work: () => Promise<unknown>) => {
    if (busy()) return;
    busy.set(true);
    note.set("");
    try {
      await work();
    } catch (error) {
      note.set(trashFailure(error));
    }
    asking.set(null);
    await props.onChanged();
    busy.set(false);
  };
  // Somebody brought it back while the person was asked: there is nothing to delete any more.
  effect(() => {
    const there = props.gone;
    const it = untracked(asking);
    if (it && !there.some((g) => g.id === it.id)) asking.set(null);
  });
  const size = () => (isWide() ? "sm" : "md");
  return (
    <View class={props.gone.length > 0 ? "gap-1 pt-2" : "gap-1"}>
      <If when={props.gone.length > 0}>
        <Button
          testID={`deleted-${props.what}s`}
          action="recently-deleted"
          variant="ghost"
          size={size()}
          class="self-start"
          label={`Recently deleted (${props.gone.length})`}
          accessibilityLabel={`${open() ? "Hide" : "Show"} what was recently deleted`}
          onPress={() => open.set(!open())}
        />
      </If>
      <If when={note()}>
        <Meta testID={`deleted-${props.what}-note`}>{note()}</Meta>
      </If>
      <If when={open()}>
        <Each of={props.gone} key={(g) => g.id}>
          {(g) => (
            <View testID={`gone-${g().id}`} class="min-h-11 flex-row items-center gap-2 py-2 max-wide:flex-col max-wide:items-stretch">
              <View class="flex-1 gap-0.5 max-wide:flex-none">
                <Text class="text-body text-foreground truncate max-wide:text-input">{g().name}</Text>
                <Text class="text-meta leading-[1.45] text-muted-foreground">{`${nameOf(g().deleted.by)} deleted it ${ago(g().deleted.at_ms)}. Kept ${howLong(g().deleted.gone_at_ms)}.`}</Text>
              </View>
              <View class="flex-row gap-2">
                <Button testID={`restore-${g().id}`} action="bring-back" about={g().name} size={size()} label="Bring back" accessibilityLabel={`Bring back ${g().name}`} disabled={busy()} onPress={() => void run(() => props.onRestore(g().id))} />
                <Button testID={`purge-${g().id}`} action="delete-for-good" about={g().name} variant="ghost" size={size()} label="Delete now" accessibilityLabel={`Delete ${g().name} for good now`} disabled={busy()} onPress={() => asking.set(g())} />
              </View>
            </View>
          )}
        </Each>
      </If>
      <Dialog open={!!asking()} onClose={() => asking.set(null)} title={`Delete this ${props.what} for good?`} testID={`purge-${props.what}`}>
        <Text class="text-body leading-[1.45] text-muted-foreground max-wide:text-input">
          {`"${asking()?.name ?? ""}" is gone for everyone at once, and nobody can bring it back.`}
        </Text>
        <ButtonRow class="justify-end">
          <Button testID={`purge-${props.what}-no`} label="Keep it" onPress={() => asking.set(null)} />
          <Button
            testID={`purge-${props.what}-yes`}
            variant="destructive"
            label="Delete for good"
            disabled={busy()}
            onPress={() => {
              const it = asking();
              if (it) void run(() => props.onDelete(it.id));
            }}
          />
        </ButtonRow>
      </Dialog>
    </View>
  );
}
