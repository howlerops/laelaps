// A session (standard §5, §6, §7 Session): the header (title, the "Needs you" pill while an
// approval is open, a mono "path · machine · agent" line, Stop and an overflow menu), the transcript
// in Geist Mono with its approvals inline (on phones a bottom sheet), and the composer pinned to the
// bottom: queued and unsent messages as muted rows, attachment chips, a mono input, attach and
// photo, and Send (Cmd/Ctrl+Enter).
//
// The transcript comes from the thread's event log over a subscription; a message goes into the
// outbox first (ui/outbox.ts), so it survives going offline and a restart.

import { cleanup, computed, effect, platform, safeArea, Scroll, signal, Text, untracked, View } from "nsh";
import { Input, Menu, MenuItem } from "nsh/base";
import { Button, Icon, IconButton, isWide, PaneHeader, Pill, Sheet, Transcript } from "../components";
import { bindKey, keyLabel, layout } from "../config/ui";
import { ApiError, newId, request, socketUrl } from "../hub";
import { attachments } from "../attachments";
import { enqueue, flushOutbox, outbox, removeEntry, retryEntry } from "../outbox";
import { apply, empty, type Envelope, type Item, pendingTasks, type Transcript as Model } from "../transcript";
import { answered, go, machineName, threads } from "../store";
import { Approval, detailOf } from "./Approval";
import { ModFooter, ModHeaderActions } from "./Mods";

const join = (...parts: (string | undefined | false | null)[]) => parts.filter(Boolean).join(" ");

/** A muted row above the composer: what it is, where it stands, and its actions. */
function QueueRow(props: { testID: string; label: string; text: string; state: string; danger?: boolean; children?: unknown }) {
  return (
    <View testID={props.testID} accessibilityLabel={props.label} class="min-h-8 flex-row items-center gap-2">
      <Text class="flex-1 font-mono text-row text-muted-foreground truncate">{props.text}</Text>
      <Text class={join("text-meta", props.danger ? "text-destructive" : "text-muted-foreground")}>{props.state}</Text>
      {props.children as never}
    </View>
  );
}

export function Session(props: { id: string }) {
  let scroller: { scrollTo?: (o: { y?: number; animated?: boolean }) => void } | null = null;
  const model = signal<Model>(empty());
  const connection = signal("Connecting…");
  const title = signal(props.id);
  const draft = signal("");
  const sendNote = signal("");
  let socket: WebSocket | null = null;
  let stopped = false;
  let retry: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    stopped = true;
    if (retry) clearTimeout(retry);
    socket?.close();
  });
  const path = (rest: string) => `/v1/threads/${encodeURIComponent(props.id)}${rest}`;
  const open = async () => {
    if (stopped) return;
    try {
      const info = await request<{ title?: string }>("GET", path(""));
      if (info?.title) title.set(info.title);
      const { ticket } = await request<{ ticket: string }>("POST", path("/subscribe-ticket"), { body: {} });
      if (stopped) return;
      const ws = new WebSocket(socketUrl(path(`/subscribe?after=${model().lastSeq}&ticket=${encodeURIComponent(ticket)}`)));
      socket = ws;
      ws.onmessage = (event: { data: unknown }) => {
        if (typeof event.data !== "string") return;
        let message: { type?: string; envelope?: Envelope; states?: Record<string, unknown>; at_seq?: number };
        try {
          message = JSON.parse(event.data);
        } catch {
          return;
        }
        if (message.type === "snapshot" && message.states && typeof message.at_seq === "number") {
          // The state as of the replay start; when ours is already past it, ours is newer.
          if (model().lastSeq <= message.at_seq) model.set({ ...model(), states: message.states });
        } else if (message.type === "event" && message.envelope) {
          const next = { ...model(), items: model().items };
          if (apply(next, message.envelope)) model.set(next);
        } else if (message.type === "live") {
          connection.set("Live");
          // Open at the latest turn, as a chat does.
          scroller?.scrollTo?.({ y: 1e7, animated: false });
        }
      };
      ws.onclose = () => {
        if (stopped) return;
        connection.set("Reconnecting…");
        retry = setTimeout(() => void open(), 2000);
      };
    } catch (error) {
      if (stopped) return;
      if (error instanceof ApiError && error.status === 404) {
        connection.set("This session was not found.");
        return;
      }
      if (error instanceof ApiError && error.status === 401) return;
      connection.set("Reconnecting…");
      retry = setTimeout(() => void open(), 2000);
    }
  };
  void open();

  // ---- sending --------------------------------------------------------------------------------
  const files = attachments();
  const send = async () => {
    const text = draft().trim();
    if (files.uploading()) {
      sendNote.set("Wait for the upload to finish.");
      return;
    }
    const ready = files.ready();
    const parts: unknown[] = [];
    if (text) parts.push({ type: "text", text });
    parts.push(...ready);
    if (parts.length === 0) {
      if (files.list().length > 0) sendNote.set("Write a message or attach a file.");
      return;
    }
    const preview = text || ready.map((part) => part.name).filter(Boolean).join(", ") || "Attachment";
    // Into the outbox first: the message survives going offline and a restart, and every retry
    // carries the same Idempotency-Key.
    const entry = await enqueue(props.id, { task_id: newId("tk"), message_id: newId("msg"), parts }, preview);
    draft.set("");
    files.sent();
    sendNote.set("Sending…");
    const outcome = (await flushOutbox()).get(entry.key);
    if (outcome?.state === "sent") {
      const reply = outcome.reply;
      sendNote.set(reply?.status === "pending" ? `Queued (${reply.position ?? 1} ahead).` : "Sent.");
    } else if (outcome?.state === "failed") sendNote.set(`The hub refused it (${outcome.status}).`);
    else sendNote.set("Waiting to send. It goes as soon as the hub is reachable.");
  };
  effect(() => bindKey("session.send", () => void send(), { when: "always" }));
  const pick = async (photo: boolean) => {
    sendNote.set("");
    const problem = await (photo ? files.pickPhoto() : files.pickFiles());
    if (problem) sendNote.set(problem);
  };
  const stopping = signal(false);
  const stop = async () => {
    const task = model().task;
    if (!task || stopping()) return;
    stopping.set(true);
    sendNote.set("");
    try {
      await request("POST", path("/cancel"), { body: { task_id: task }, key: true });
      sendNote.set("Stopping…");
    } catch {
      sendNote.set("Could not stop the run. Try again.");
    }
    stopping.set(false);
  };
  const removePending = async (taskId: string) => {
    sendNote.set("");
    try {
      await request("DELETE", path(`/pending/${encodeURIComponent(taskId)}`), { key: true });
    } catch (error) {
      // Already started or gone: the queue the hub sends next shows it.
      if (!(error instanceof ApiError && error.status === 404)) {
        sendNote.set(`Could not remove it${error instanceof ApiError ? ` (${error.status})` : ""}. Try again.`);
      }
    }
  };
  const waiting = () => outbox().filter((entry) => entry.thread_id === props.id);

  // ---- what the header and the approvals read -------------------------------------------------
  const row = () => threads().find((t) => t.thread_id === props.id);
  const meta = () => {
    const r = row();
    if (!r) return "";
    const parts: Record<string, string | null | undefined> = { path: r.workspace, machine: machineName(r.machine_id), agent: r.agent };
    return layout()
      .session.meta.map((field) => parts[field])
      .filter(Boolean)
      .join(" · ");
  };
  const machine = () => {
    const r = row();
    return r ? machineName(r.machine_id) : "";
  };
  const openApprovals = () => model().items.filter((item) => item.kind === "interrupt" && !item.outcome && (item.options ?? []).length > 0);
  const needsYou = () => openApprovals().length > 0 || (row()?.pending_interrupts ?? []).length > 0;
  const toolOf = (interrupt: Item) => model().items.find((item) => item.kind === "tool" && item.key === interrupt.toolCallId);
  // "Working…" while a task runs and nothing waits on a person.
  const running = () => model().task !== null && openApprovals().length === 0;

  // Phones: an approval comes up as a bottom sheet once, when it first shows; dismissed, the inline
  // row opens it again.
  const sheetFor = signal("");
  const seen = new Set<string>();
  const useSheet = () => !isWide() && layout().session.approvalSheet;
  const noticeApprovals = () => {
    for (const item of openApprovals()) {
      if (seen.has(item.key)) continue;
      seen.add(item.key);
      // A sheet whose approval was answered elsewhere no longer counts as open.
      if (useSheet() && !sheetItem()) sheetFor.set(item.key);
    }
    return null;
  };
  const sheetItem = () => openApprovals().find((item) => item.key === sheetFor());

  // The card is made once per approval: later events (a new line of output, a poll) must not make
  // its buttons again under a press, so what it reads is read untracked.
  const approval = (item: Item) => (
    <>
      {() =>
        useSheet() ? (
          <View class="flex-row items-center gap-3 rounded-lg border border-border bg-card px-3 py-2">
            <Pill label="Needs you" />
            <Text class="flex-1 text-body text-foreground truncate">{item.title ?? "Approval"}</Text>
            <Button testID={`review-${item.key}`} size="sm" label="Review" onPress={() => sheetFor.set(item.key)} />
          </View>
        ) : (
          untracked(() => (
            <Approval
              threadId={props.id}
              interruptId={item.key}
              title={item.title ?? "Approval"}
              options={item.options ?? []}
              detail={detailOf(item, toolOf(item), machine())}
            />
          ))
        )
      }
    </>
  );
  const sheetKey = computed(() => sheetItem()?.key ?? "");



  return (
    <View class="flex-1">
      {() => noticeApprovals()}
      <PaneHeader
        title={title()}
        subtitle={meta()}
        mono
        badge={needsYou() ? <Pill testID="session-needs-you" label="Needs you" /> : undefined}
        onBack={() => go({ name: "home" })}
        status={<><Text class="text-meta text-muted-foreground">·</Text><Text testID="connection" class={connection() === "Live" ? "text-meta text-working" : "text-meta text-muted-foreground"}>{connection()}</Text></>}
        actions={
          <>
            <ModHeaderActions threadId={props.id} />
            <If when={model().task !== null}>
              <Button testID="stop" size="sm" label="Stop" disabled={stopping()} onPress={() => void stop()} />
            </If>
            <Menu
              placement="bottom"
              align="end"
              offset={6}
              popupClass="min-w-52 rounded-lg border border-border bg-popover p-1 shadow-[0_8px_24px_rgb(0_0_0/0.35)]"
              backdropClass="bg-scrim"
              trigger={
                <View testID="session-more" accessibilityLabel="More" class="size-7 items-center justify-center rounded-sm hover:bg-accent max-wide:size-11">
                  <Icon name="more" tone="muted-foreground" />
                </View>
              }
            >
              <If when={row()}>
                <MenuItem
                  testID="session-machine"
                  class="h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent"
                  onSelect={() => go({ name: "machine", id: row()!.machine_id })}
                >
                  <Text>{`Open ${machine()}`}</Text>
                </MenuItem>
              </If>
              <MenuItem
                testID="session-close"
                class="h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent"
                onSelect={() => go({ name: "home" })}
              >
                <Text>Close</Text>
              </MenuItem>
            </Menu>
          </>
        }
      />
      <If when={answered()}>
        <Text testID="answered" class="px-4 pt-2 text-meta text-muted-foreground wide:px-6">
          {answered()}
        </Text>
      </If>
      <Scroll testID="transcript" class="flex-1" ref={(r: unknown) => (scroller = r as typeof scroller)}>
        <View class="w-full max-w-[808px] self-center p-4 wide:px-6">
          <Transcript items={model().items} running={running()} approval={approval} />
          <If when={model().items.length === 0 && connection() === "Live"}>
            <Text class="py-8 text-center text-body text-muted-foreground">Nothing here yet. Send a message to start.</Text>
          </If>
        </View>
      </Scroll>

      {/* The composer, pinned to the bottom (above the keyboard and the home indicator). */}
      <View
        testID="composer-bar"
        class="gap-2 border-t border-border bg-background px-4 pt-2 wide:px-6"
        style={{ paddingBottom: 12 + (isWide() ? 0 : safeArea().bottom) }}
      >
        <View class="w-full max-w-[760px] gap-1 self-center">
          <ModFooter threadId={props.id} />
          <Each of={pendingTasks(model())} key={(task) => task.task_id}>
            {(task) => (
              <QueueRow testID={`pending-${task().task_id}`} label={`Queued: ${task().preview || task().task_id}`} text={task().preview || task().task_id} state="Queued">
                <Button testID={`remove-${task().task_id}`} variant="ghost" size="sm" label="Remove" onPress={() => void removePending(task().task_id)} />
              </QueueRow>
            )}
          </Each>
          <Each of={waiting()} key={(entry) => entry.key}>
            {(entry) => (
              <QueueRow
                testID={`outbox-${entry().key}`}
                label={entry().error ? `Failed (${entry().error}): ${entry().preview}` : `Waiting to send: ${entry().preview}`}
                text={entry().preview}
                state={entry().error ? `Failed · ${entry().error}` : "Sending…"}
                danger={!!entry().error}
              >
                <If when={entry().error}>
                  <Button testID={`retry-${entry().key}`} variant="ghost" size="sm" label="Retry" onPress={() => void retryEntry(entry().key)} />
                </If>
                <Button testID={`discard-${entry().key}`} variant="ghost" size="sm" label="Discard" onPress={() => void removeEntry(entry().key)} />
              </QueueRow>
            )}
          </Each>
          <If when={files.list().length > 0}>
            <View class="flex-row flex-wrap gap-1.5 py-1">
              <Each of={files.list()} key={(file) => file.id}>
                {(file) => {
                  const state = () => (file().status === "uploading" ? "Uploading…" : file().status === "error" ? (file().error ?? "Failed") : "Ready");
                  return (
                    <View
                      testID={`attachment-${file().name}`}
                      accessibilityLabel={`${file().name}: ${state()}`}
                      class={join(
                        "h-7 flex-row items-center gap-1.5 rounded-full border bg-raised pl-3 pr-1",
                        file().status === "error" ? "border-destructive" : "border-border",
                      )}
                    >
                      <Text class="font-mono text-meta text-foreground">{file().name}</Text>
                      <Text class={join("text-meta", file().status === "error" ? "text-destructive" : "text-muted-foreground")}>{state()}</Text>
                      <IconButton testID={`unattach-${file().name}`} icon="close" label={`Remove ${file().name}`} onPress={() => files.remove(file().id)} class="size-5 rounded-full" />
                    </View>
                  );
                }}
              </Each>
            </View>
          </If>
          <View class="gap-1 rounded-lg border border-border bg-raised px-3 py-2 focus-within:border-border-strong">
            <View class="flex-row items-start">
              <Text class="w-5 pt-px font-mono text-row leading-[1.5] text-muted-foreground max-wide:text-input">❯</Text>
              <Input
                testID="composer"
                multiline
                value={draft()}
                onChange={(e) => draft.set(e.value)}
                placeholder="Message"
                accessibilityLabel="Message"
                class="max-h-40 min-h-6 flex-1 font-mono text-row leading-[1.5] text-foreground placeholder:text-muted-foreground max-wide:text-input"
              />
            </View>
            <View class="flex-row items-center gap-1">
              {/* A terminal has no system picker, so the terminal app offers no Attach or Photo. */}
              <If when={platform.idiom !== "terminal"}>
                <IconButton testID="attach" icon="attach" label="Attach a file" large={!isWide()} onPress={() => void pick(false)} />
                <IconButton testID="photo" icon="image" label="Add a photo" large={!isWide()} onPress={() => void pick(true)} />
              </If>
              <View class="flex-1" />
              <If when={platform.desktop}>
                <Text class="font-mono text-label text-muted-foreground">{`${keyLabel("session.send")} to send`}</Text>
              </If>
              <Button testID="send" variant="primary" size="sm" label="Send" onPress={() => void send().then(() => scroller?.scrollTo?.({ y: 1e7, animated: true }))} />
            </View>
          </View>
          <If when={sendNote()}>
            <Text testID="send-note" class="text-meta text-muted-foreground">
              {sendNote()}
            </Text>
          </If>
        </View>
      </View>

      <Sheet open={!!sheetKey()} onClose={() => sheetFor.set("")} testID="approval-sheet" title="">
        {() => {
          // Made again only when another approval comes up, never for the events around it.
          if (!sheetKey()) return null;
          const item = untracked(() => sheetItem());
          if (!item) return null;
          return untracked(() => (
            <Approval
              layout="sheet"
              threadId={props.id}
              interruptId={item.key}
              title={item.title ?? "Approval"}
              options={item.options ?? []}
              detail={detailOf(item, toolOf(item), machine())}
              onAnswered={() => sheetFor.set("")}
            />
          ));
        }}
      </Sheet>
    </View>
  );
}
