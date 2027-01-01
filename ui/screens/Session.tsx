// A task (standard §5, §6, §7 Task): its title and where it works, the conversation, then where you
// type. While the agent waits for an answer, its question stands there instead, in the gold frame.
// Under it one line says how the task stands, beside the hound's strip. With room for it, a side
// panel lists the steps, the changed files and the pull requests.
//
// The transcript comes from the thread's event log over a subscription; a message goes into the
// outbox first (ui/outbox.ts), so it survives going offline and a restart.

import { cleanup, computed, effect, openUrl, platform, safeArea, Scroll, signal, Storage, Text, untracked, View } from "nsh";
import { Button as BaseButton, Input, Menu, MenuItem } from "nsh/base";
import { Button, ButtonRow, Dialog, FileView, Icon, isWide, MarkStrip, OnTheTrail, PaneHeader, StatusDot, Trail, Transcript, WorkBody, WorkLine, WorkPage } from "../components";
import { bindKey, keyLabel, layout, roomForPanel, setSidePanel, sidePanel } from "../config/ui";
import { agentLabel, AGENTS, ApiError, archiveWorkspace, newId, ownWorkspaces, reachesClaude, request, session, SIGNIN_PROGRAM, socketUrl, startWorkspace, type ThreadLink, threadLinks, wakeWorkspace, workspaceFailure } from "../hub";
import { asked } from "../answers";
import { currentStep, lasted, type Step } from "../progress";
import { attachments } from "../attachments";
import { enqueue, flushOutbox, landed, outbox, removeEntry, retryEntry } from "../outbox";
import { apply, ciAllowNote, ciRefused, empty, type Envelope, type Failure, failureOf, type Item, notPushed, pendingTasks, PUSH_AGAIN, type Transcript as Model } from "../transcript";
import { answered, cloud, computer, go, isAdmin, isCloudId, isGone, lookForCopy, machineName, machineOf, refresh, refreshCloud, threads, workspaceOf } from "../store";
import { workView } from "../workview";
import { contextOn, entrySaver, wordsFrom } from "../context";
import { Answers } from "./Answers";
import { Approval, detailOf } from "./Approval";
import { type Draft, Editor, StartedWith, taskContext, TaskSuggestions } from "./Context";
import { AppCard } from "./AppCard";
import { PullCards } from "./PullCards";
import { copyName, mayCopy, openCopy, openTaskLike } from "./draft";
import { typingTo } from "./early";
import { AttachButtons, FileChips } from "./Files";
import { ModFooter, ModHeaderActions } from "./Mods";
import { Picks } from "./Picks";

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

const NOT_FOUND = "This task was not found";

export function Session(props: { id: string }) {
  let scroller: { scrollTo?: (o: { y?: number; animated?: boolean }) => void } | null = null;
  const model = signal<Model>(empty());
  const connection = signal("Connecting…");
  // The hub's title once read; until then (or when it has none) the header says the task in words,
  // never its id (M4-014b).
  const title = signal("");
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
  // M7-018: the page opens from the last copy of the task saved on this device, then the
  // subscription brings what came since (after its last seq).
  const cacheKey = () => `laelaps.task.${session()?.user?.id ?? "me"}.${props.id}`;
  let savedSeq = 0;
  const save = () => {
    const m = model();
    if (m.lastSeq <= savedSeq) return;
    const text = JSON.stringify(m);
    // A long task is not kept: it would crowd the app's storage.
    if (text.length > 400_000) return;
    savedSeq = m.lastSeq;
    void Storage.setItem(cacheKey(), text).catch(() => undefined);
  };
  const saver = setInterval(save, 3000);
  cleanup(() => {
    clearInterval(saver);
    save();
  });
  const restore = async () => {
    try {
      const raw = await Storage.getItem(cacheKey());
      const cached = raw ? (JSON.parse(raw) as Model) : null;
      if (cached && typeof cached.lastSeq === "number" && Array.isArray(cached.items) && model().lastSeq === 0) {
        model.set({ ...empty(), ...cached });
        savedSeq = cached.lastSeq;
      }
    } catch {
      // A copy that does not read is replaced by the next save.
    }
  };
  const open = async () => {
    if (stopped) return;
    try {
      // The title and the ticket at once: one wait, not two, before the task shows.
      const [info, { ticket }] = await Promise.all([
        request<{ title?: string }>("GET", path("")),
        request<{ ticket: string }>("POST", path("/subscribe-ticket"), { body: {} }),
      ]);
      if (info?.title) title.set(info.title);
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
        connection.set(NOT_FOUND);
        return;
      }
      if (error instanceof ApiError && error.status === 401) return;
      connection.set("Reconnecting…");
      retry = setTimeout(() => void open(), 2000);
    }
  };
  void restore().then(() => open());

  // ---- sending --------------------------------------------------------------------------------
  const files = attachments();
  /** The message the note under the box speaks of, until the conversation shows it. */
  const noted = signal("");
  effect(() => {
    const id = noted();
    if (id && model().items.some((item) => item.kind === "user" && item.key === id)) {
      untracked(() => {
        noted.set("");
        sendNote.set("");
      });
    }
  });
  const post = async (parts: unknown[], preview: string) => {
    // Into the outbox first: the message survives going offline and a restart, and every retry
    // carries the same Idempotency-Key.
    const message = newId("msg");
    const entry = await enqueue(props.id, { task_id: newId("tk"), message_id: message, parts, now: can("steers") && online() }, preview);
    sendNote.set("Sending…");
    // The hub's answer can take as long as a wake. The conversation shows the message before.
    noted.set(message);
    // One that was already going when this was queued did not have it.
    const outcome = (await flushOutbox()).get(entry.key) ?? (await flushOutbox()).get(entry.key);
    if (outcome?.state === "sent") {
      const reply = outcome.reply;
      // One on its way to the agent, or waiting, has a line of its own above the box.
      sendNote.set(reply?.sending ? "" : reply?.status === "pending" ? `Queued (${reply.position ?? 1} ahead).` : "Sent.");
      // Over once the conversation shows the message, which may be before this line.
      noted.set(message);
    } else if (outcome?.state === "failed") sendNote.set(`That didn't go through (${outcome.status}).`);
    else {
      sendNote.set("Waiting to send. It goes as soon as you are back online.");
      noted.set(message);
    }
  };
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
    draft.set("");
    files.sent();
    await post(parts, preview);
  };
  effect(() => bindKey("session.send", () => void send(), { when: "always" }));
  // ---- a CI change GitHub refused (M1A-017f) ------------------------------------------------------
  const ciNote = signal("");
  const ciBusy = signal(false);
  const allowCi = async () => {
    const repo = ciRefused(model());
    const ws = workspace();
    if (!repo || !ws) return;
    ciBusy.set(true);
    ciNote.set("");
    try {
      const answer = await request<{ needed?: unknown }>("POST", `/v1/workspaces/${encodeURIComponent(ws.workspace_id)}/ci-files`, { body: { repo } });
      ciNote.set(ciAllowNote(answer));
      if (answer?.needed !== false) await post([{ type: "text", text: PUSH_AGAIN }], PUSH_AGAIN);
    } catch (error) {
      ciNote.set(error instanceof ApiError && error.status === 403 ? "Only the workspace's owner can allow this." : "That didn't go through. Try again.");
    }
    ciBusy.set(false);
  };
  // ---- delete (M4-015a) -------------------------------------------------------------------------
  const deleting = signal(false);
  const deleteBusy = signal(false);
  const deleteNote = signal("");
  /** This task's own cloud copy, made for it and used by nothing else: removed with the task. */
  const ownCopy = () => {
    const ws = workspace();
    if (!ws || ws.launch_thread_id !== props.id) return null;
    const others = threads().filter((t) => t.machine_id === ws.machine_id && t.thread_id !== props.id);
    const lends = cloud().some((w) => w.login_from === ws.workspace_id && w.status !== "archived");
    return others.length === 0 && !lends ? ws : null;
  };
  const unpushed = () => inCloud() && links().length === 0;
  const deleteTask = async () => {
    if (deleteBusy()) return;
    deleteBusy.set(true);
    deleteNote.set("");
    const copy = ownCopy();
    try {
      // The hub stops a running agent itself before it deletes the task.
      await request("DELETE", path(""), { key: true });
    } catch (error) {
      if (!(error instanceof ApiError && error.status === 404)) {
        deleteNote.set(`Couldn't delete it${error instanceof ApiError ? ` (${error.status})` : ""}. Try again.`);
        deleteBusy.set(false);
        return;
      }
    }
    if (copy) {
      try {
        await archiveWorkspace(copy.workspace_id);
      } catch {
        // The task is gone; its copy can still be removed from Where it runs.
      }
    }
    deleteBusy.set(false);
    deleting.set(false);
    void refresh();
    void refreshCloud();
    go({ name: "home" });
  };

  const stopping = signal(false);
  /** The task that "Stopping…" is about: the line goes when it has stopped. */
  let stoppingTask: string | null = null;
  effect(() => {
    const task = model().task;
    if (stoppingTask === null || task === stoppingTask) return;
    stoppingTask = null;
    if (untracked(sendNote) === STOPPING) sendNote.set("");
  });
  const stop = async () => {
    const task = model().task;
    if (!task || stopping()) return;
    stopping.set(true);
    sendNote.set("");
    try {
      await request("POST", path("/cancel"), { body: { task_id: task }, key: true });
      // It can have stopped before the answer came: then there is nothing left to say.
      if (model().task === task) {
        stoppingTask = task;
        sendNote.set(STOPPING);
      }
    } catch {
      sendNote.set("Couldn't stop it. Try again.");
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
  /** A waiting message goes to the agent now, in the middle of its work. */
  const sendNow = async (taskId: string) => {
    sendNote.set("");
    try {
      await request("POST", path(`/pending/${encodeURIComponent(taskId)}/now`), { key: true });
    } catch (error) {
      const status = error instanceof ApiError ? error.status : 0;
      // Started, or gone, by now: the queue the hub sends next shows it.
      if (status === 404 || (status === 409 && (error as ApiError).code === "task_started")) return;
      sendNote.set(
        status === 400 ? "Only words can reach it while it works, so this one goes after this turn."
        : status === 409 ? "It's stopping, so this one goes next."
        : `Couldn't send it now${status ? ` (${status})` : ""}. It still goes after this turn.`,
      );
    }
  };
  // Jan 1 (real-model run): a message the hub had already queued showed twice for a few seconds, as
  // "Queued" and as "Sending… / Discard", until the outbox let go of it. One the hub lists is shown once.
  const unsent = () => outbox().filter((entry) => entry.thread_id === props.id);
  /** The rows of those: one the hub already lists as queued has its row there, and the outbox lets go
   * of it a moment later (the effect on `unsent` below). */
  const unsentRows = () => {
    const queued = new Set(pendingTasks(model()).map((task) => task.task_id));
    return unsent().filter((entry) => !queued.has(entry.body.task_id));
  };
  // ---- what the screen reads --------------------------------------------------------------------
  const row = () => threads().find((t) => t.thread_id === props.id);
  /** Whose task it is, when it isn't yours: you read along, and they alone write and answer. */
  const person = () => row()?.person ?? "";
  // M7-017: a task on Teumi's test model says so wherever its agent is named.
  const agent = () => `${agentLabel(row()?.agent)}${workspace()?.test_model ? " (test model)" : ""}`;
  /** The cloud workspace it runs in, if it does. */
  const workspace = () => (row() ? workspaceOf(row()!.machine_id) : undefined);
  const machine = () => {
    const r = row();
    return r ? machineName(r.machine_id) : "";
  };
  /** "orders-api on sm/rate-limit" for cloud work; a computer's own tasks say the layout's fields. */
  const meta = () => {
    const r = row();
    if (!r) return "";
    const repos = workspace()?.repos ?? [];
    if (repos.length > 0) {
      const first = repos[0]!;
      const name = first.dir || first.repo.split("/").at(-1)!;
      const more = repos.length > 1 ? ` and ${repos.length - 1} more` : "";
      return `${name}${more}${first.work_branch ? ` on ${first.work_branch}` : ""}`;
    }
    const parts: Record<string, string | null | undefined> = { path: inCloud() ? "" : r.workspace, machine: machine(), agent: agent() };
    return layout()
      .session.meta.map((field) => parts[field])
      .filter(Boolean)
      .join(" · ");
  };
  const inCloud = () => !!row() && isCloudId(row()!.machine_id);
  /** Its cloud copy was archived: what is here stays readable, and nothing more can run. */
  const gone = () => !!row() && isGone(row()!.machine_id);
  effect(() => {
    const id = row()?.machine_id;
    if (id) untracked(() => void lookForCopy(id));
  });
  const where = () => (gone() ? "in a copy that is gone" : inCloud() ? "in this task's own copy" : machine() ? `on ${machine()}` : "");
  const questions = () => model().items.filter((item) => item.kind === "interrupt" && !item.outcome && (item.options ?? []).length > 0);
  const waiting = () => questions().length > 0 || (row()?.pending_interrupts ?? []).length > 0;
  const toolOf = (interrupt: Item) => model().items.find((item) => item.kind === "tool" && item.key === interrupt.toolCallId);
  const live = () => connection() === "Live";
  const online = () => machineOf(row()?.machine_id ?? "")?.presence?.state === "online";
  /** Whether its runner says it can: `picks` (change the mode, model or effort; an older one would show
   * the wrong mode) and `steers` (give the agent a message while it works). */
  const can = (feature: string) => (machineOf(row()?.machine_id ?? "")?.capabilities?.features ?? []).includes(feature);
  /** What the agent asked last, with its answers as buttons, while nothing runs or waits to go. */
  const back = computed(() => (!person() && live() && model().task === null && !waiting() && unsent().length === 0 ? asked(model().items, true) : { answers: [], key: "" }));
  // Jan 1 (real-model run): "Sent: Yes, this once" stayed over the conversation after the answer
  // showed in it ("Yes, this once: Write notes/hello.txt"). Once every question has its answer in the
  // conversation, the note is gone; a failure ("Could not …") stays until the page is left.
  effect(() => {
    const items = model().items;
    if (!answered().startsWith("Sent: ")) return;
    const asks = items.filter((item) => item.kind === "interrupt");
    if (asks.length > 0 && asks.every((item) => item.outcome)) untracked(() => answered.set(""));
  });
  /** The question that was answered with a press, until the answer shows. */
  const answeredHere = signal("");
  /** On its way to the task. The trail runs once on the page: under the hound while there is nothing
   * else to show, else at the foot. */
  const connecting = () => !live() && connection() !== NOT_FOUND;
  const blank = () => model().items.length === 0;
  const started = () => model().items.some((item) => item.kind === "run");
  /** A run is going on and nothing waits on a person. */
  const running = () => model().task !== null && questions().length === 0 && started();
  /** Cloud work whose agent has not begun: its copy is still being made ready. */
  const gettingReady = () => live() && !!workspace() && !started() && (model().items.length > 0 || workspace()?.launch_thread_id === props.id);
  /** It takes too long: the page names the step it is stuck on, and what to do. */
  const readyLate = () => gettingReady() && !!step()?.late && now() - step()!.since > READY_LIMIT_MS;
  const readyTimer = setInterval(() => {
    if (gettingReady()) void refreshCloud();
  }, 4000);
  cleanup(() => clearInterval(readyTimer));
  const lastRun = () => model().items.filter((item) => item.kind === "run").at(-1);
  // M7-018: the step the task is on, from what the page knows, with a clock while one is open.
  const now = signal(Date.now());
  const clock = setInterval(() => now.set(Date.now()), 1000);
  cleanup(() => clearInterval(clock));
  // A message the conversation shows, or that waits its turn there, has arrived: the hub's answer to it
  // can take as long as a wake. For one that waits, the answer says more, so it has a moment to come.
  effect(() => {
    const going = unsent();
    if (going.length === 0) return;
    const queue = pendingTasks(model());
    for (const entry of going) {
      const at = queue.findIndex((task) => task.task_id === entry.body.task_id);
      const shown = model().items.some((item) => item.kind === "user" && item.key === entry.body.message_id);
      if (shown || (at >= 0 && now() - Date.parse(entry.queued_at) > ANSWER_MS))
        untracked(() => void landed(entry.key, at < 0 ? null : { status: "pending", position: at + 1, sending: queue[at]!.sending }));
    }
  });
  /** When a wake was last asked for here, and what came of it, beside its button. */
  const wokenAt = signal(0);
  const wakeNote = signal("");
  const step = (): Step | null =>
    currentStep({
      now: now(),
      unsent: unsent().map((entry) => ({ at: Date.parse(entry.queued_at) || now(), failed: !!entry.error })),
      transcript: model(),
      inCloud: inCloud(),
      gone: gone(),
      runState: workspace()?.run_state ?? null,
      online: online(),
      agent: agent(),
      wokenAt: wokenAt(),
    });
  /** Asked again, and the agent is not at it yet: the step's own line says so, not "Thinking". */
  const beforeRun = () => step()?.key !== "sending" && onItsWay(step());
  // A waking or starting copy: its workspace's state is read again every few seconds.
  const stepTimer = setInterval(() => {
    const key = step()?.key;
    if (key === "waking" || key === "connecting" || key === "starting") void refreshCloud();
  }, 4000);
  cleanup(() => clearInterval(stepTimer));
  const retrying = signal(false);
  const retryStep = async (s: Step) => {
    if (retrying()) return;
    retrying.set(true);
    sendNote.set("");
    try {
      if (s.retry === "send") await flushOutbox();
      else if (s.retry === "stop") await stop();
      else if (s.retry === "wake") {
        const w = workspace();
        if (w) {
          wakeNote.set("Waking it…");
          try {
            await startWorkspace(w.workspace_id);
            wokenAt.set(Date.now());
            wakeNote.set("");
          } catch (error) {
            // Up already, as far as Laelaps knows: its runner is what is late.
            wakeNote.set(
              error instanceof ApiError && error.status === 409 ?
                "It couldn't be woken: Laelaps has it as awake already, but it isn't answering. Try again in a minute, or start the task again."
              : `It couldn't be woken. ${workspaceFailure(error)}`,
            );
          }
          void refreshCloud();
        }
      }
    } finally {
      retrying.set(false);
    }
  };
  /** How the task stands, in the bottom line's words. */
  const standing = (): string => {
    if (!live()) return connection();
    if (waiting()) return person() ? `Waiting for ${person()}` : "Waiting for you";
    if (gettingReady() && !readyLate()) return "Getting ready";
    const s = step();
    if (s && s.key !== "running" && s.key !== "thinking") return s.text;
    if (running()) return "Working";
    const last = lastRun();
    if (!last) return "Ready";
    if (last.status === "error") return "Failed";
    if (last.asks) return person() ? `Waiting for ${person()}` : "Waiting for you";
    // Its own end says so at once; the list of tasks hears it only with the next poll.
    if (last.status === "stopped") return "Stopped";
    return notPushed(model()) ? "Not pushed" : "Done";
  };

  /** What the last run's end in an error comes to, while nothing else has begun. */
  const failed = () => {
    const last = lastRun();
    return !person() && live() && model().task === null && unsent().length === 0 && last?.status === "error" ? failureOf(last, agent()) : null;
  };
  /** Whether this copy can be signed in by itself: a wake doesn't copy the sign-in again, so one made on
   * Your computer reaches only new copies. ChatGPT's is lent by Your computer, and is renewed there. */
  const signsInHere = () => {
    const w = workspace();
    const lent = computer()?.signins;
    return !!w && !w.claude_api_key && row()?.agent !== "codex" && reachesClaude(w) && ownWorkspaces([w], session()?.user?.id).length > 0 && (!!lent?.claude || !lent?.chatgpt);
  };
  const signinNote = signal("");
  const signingIn = signal(false);
  const signIn = async () => {
    const w = workspace();
    if (!w || !signsInHere()) return go({ name: "computer" });
    if (signingIn()) return;
    // The sign-in runs in the copy, which sleeps when nothing has used it for a while.
    if (!online()) {
      signingIn.set(true);
      signinNote.set("Waking this task's copy first…");
      try {
        await wakeWorkspace(w.workspace_id);
        signinNote.set("");
      } catch (error) {
        signinNote.set(`It couldn't be woken. ${workspaceFailure(error)}`);
        return;
      } finally {
        signingIn.set(false);
      }
      if (stopped) return;
    }
    go({ name: "terminal", id: w.workspace_id, program: SIGNIN_PROGRAM.claude, back: { thread: props.id } });
  };
  /** The last message once more. Its files aren't kept on this page, so with some it goes back into the
   * box, for them to be attached again. */
  const sendAgain = () => {
    const last = model().items.filter((item) => item.kind === "user").at(-1);
    if (!last) return;
    const text = last.text ?? "";
    if (!last.files?.length && text) return void post([{ type: "text", text }], text);
    draft.set(text);
    sendNote.set("Attach its files again, then press Send.");
  };
  const startAgain = () => {
    const words = model().items.find((item) => item.kind === "user")?.text ?? "";
    const repos = (workspace()?.repos ?? []).map((r) => ({ repo: r.repo, branch: r.branch ?? "", issue: r.issue ? String(r.issue) : "" }));
    openTaskLike(words, { repos, agent: AGENTS.find((a) => a.id === row()?.agent)?.id ?? "teumi" });
  };

  // The question is made once each: later events (a new line of output, a poll) must not make its
  // buttons again under a press, so what it reads is read untracked.
  const questionKey = computed(() => questions()[0]?.key ?? "");
  const question = () => {
    if (!questionKey()) return null;
    return untracked(() => {
      const item = questions()[0];
      if (!item) return null;
      return (
        <Approval
          threadId={props.id}
          interruptId={item.key}
          title={item.title ?? "The agent asks"}
          options={item.options ?? []}
          detail={detailOf(item, toolOf(item), where())}
          onInstead={(text) => void post([{ type: "text", text }], text)}
        />
      );
    });
  };

  // ---- the pull requests ------------------------------------------------------------------------
  const links = signal<ThreadLink[]>([]);
  const readLinks = () =>
    void threadLinks(props.id).then(
      (found) => {
        if (!stopped) links.set(found.filter((l) => l.kind === "pull_request"));
      },
      () => {},
    );
  // Read on opening and each time a run ends; while one goes on, now and then.
  effect(() => {
    model().task;
    readLinks();
  });
  const linkTimer = setInterval(() => {
    if (model().task) readLinks();
  }, 20_000);
  cleanup(() => clearInterval(linkTimer));
  const prName = (l: ThreadLink) => (l.number ? `Pull request #${l.number}` : "Pull request");
  const openLink = (l: ThreadLink) => void openUrl(l.url).catch(() => {});

  // ---- shared context ---------------------------------------------------------------------------
  const context = taskContext(props.id, () => contextOn() === true && inCloud());
  const drafting = signal<Draft | null>(null);
  // Read on opening and each time a run ends: that is when an agent's suggestions arrive.
  // The hub stores them just after it says so, hence the second look.
  let ran = false;
  let again: ReturnType<typeof setTimeout> | undefined;
  effect(() => {
    if (!contextOn() || !inCloud()) return;
    const busy = !!model().task;
    if (!busy) {
      untracked(() => void context.load());
      if (ran) again = setTimeout(() => void context.load(), 4000);
    }
    ran = busy;
  });
  cleanup(() => clearTimeout(again));
  const keepMessage = (item: Item) => {
    const save = entrySaver();
    drafting.set({
      title: "Keep this",
      action: "Keep",
      words: wordsFrom(item.text ?? ""),
      save: (words) => save({ ...words, thread_id: props.id, message_id: item.key }),
      done: "Kept",
    });
  };
  const canKeep = () => contextOn() === true && (context.data()?.projects ?? []).length > 0;

  // ---- its steps and files (docs/ux/steps.md) ------------------------------------------------------
  const panel = () => roomForPanel() && sidePanel();
  const work = workView({ items: () => model().items, running: () => model().task !== null && started(), root: () => row()?.workspace ?? "", beside: panel });
  /** Where there is no room for the panel its page takes the whole place, and an opened file with it. */
  const paged = () => !panel() && (work.page() || work.path() !== null);
  const foot = () => (
    <WorkFoot links={links()} prName={prName} onOpen={openLink} where={gone() ? "A copy that is gone" : inCloud() ? "Its own copy in the cloud" : machine() ? `On ${machine()}` : ""} agent={agent()} />
  );
  const shownTitle = () => `${workspace()?.test_model ? "Test model · " : ""}${plainTitle()}`;
  const plainTitle = () => {
    const named = title() || row()?.title;
    if (named && named !== props.id) return named;
    const asked = (model().items.find((item) => item.kind === "user")?.text ?? "").trim().split("\n")[0] ?? "";
    return asked ? (asked.length > 60 ? `${asked.slice(0, 59)}…` : asked) : "New task";
  };

  return (
    <View class="flex-1">
    <View class={join("flex-1", paged() && "invisible")}>
      <PaneHeader
        title={shownTitle()}
        subtitle={meta()}
        onBack={() => go({ name: "home" })}
        actions={
          <>
            <ModHeaderActions threadId={props.id} />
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
                  onSelect={() => {
                    const cloud = workspace();
                    go(cloud ? { name: "workspace", id: cloud.workspace_id } : { name: "machine", id: row()!.machine_id });
                  }}
                >
                  <Text>{workspace() ? "Where it runs" : `Open ${machine()}`}</Text>
                </MenuItem>
              </If>
              <If when={mayCopy(workspace())}>
                <MenuItem
                  testID="session-copy"
                  class="h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent"
                  onSelect={() => openCopy(workspace()!, AGENTS.find((a) => a.id === row()?.agent)?.id)}
                >
                  <Text>New task from here</Text>
                </MenuItem>
              </If>
              <If when={roomForPanel()}>
                <MenuItem
                  testID="session-panel"
                  class="h-9 flex-row items-center rounded-md px-3 text-body text-popover-foreground hover:bg-accent focus:bg-accent"
                  onSelect={() => setSidePanel(!sidePanel())}
                >
                  <Text>{sidePanel() ? "Hide the side panel" : "Show the side panel"}</Text>
                </MenuItem>
              </If>
              <If when={isAdmin() && !person()}>
                <MenuItem
                  testID="session-delete"
                  class="h-9 flex-row items-center rounded-md px-3 text-body text-destructive hover:bg-accent focus:bg-accent"
                  onSelect={() => {
                    deleteNote.set("");
                    deleting.set(true);
                  }}
                >
                  <Text>Delete task</Text>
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
      <View class="flex-1 flex-row">
        <View class="flex-1">
          {/* An opened file stands over the conversation, which stays where it was read. */}
          <View class="flex-1">
          <View class={join("flex-1", panel() && work.path() !== null && "invisible")}>
          <Scroll testID="transcript" class="flex-1" ref={(r: unknown) => (scroller = r as typeof scroller)}>
            <View class="w-full max-w-[808px] gap-4 self-center p-4 wide:px-6">
              <StartedWith data={context.data()} />
              <Transcript items={model().items} running={running() && !beforeRun()} me={session()?.user?.id} agent={agent()} backups={(workspace()?.repos ?? []).length > 0} onKeep={canKeep() ? keepMessage : undefined} work={work} />
              <If when={gettingReady() && !readyLate()}>
                <GettingReady copyOf={workspace()?.fork_from ? copyName(workspace()!.fork_from) : ""} awake={workspace()?.run_state === "running"} connected={machineOf(row()?.machine_id ?? "")?.presence?.state === "online"} agent={agent()} />
              </If>
              <If when={(!gettingReady() || readyLate()) && !!step()}>
                <StepLine step={step()!} now={now()} live={live()} busy={retrying()} note={wakeNote()} onRetry={person() ? undefined : (s) => void retryStep(s)} onSignin={isAdmin() && !person() ? () => go({ name: "computer" }) : undefined} />
              </If>
              <If when={back().answers.length > 0 && back().key !== answeredHere()}>
                <Answers answers={back().answers} onPick={(words) => (answeredHere.set(back().key), void post([{ type: "text", text: words }], words))} />
              </If>
              <If when={live() && gone() && isAdmin() && !person() && model().task === null}>
                <View testID="copy-gone" class="gap-3 rounded-md border-2 border-attention p-4">
                  <View class="gap-1">
                    <Text class="text-body font-semibold text-foreground max-wide:text-input">This task's copy is gone</Text>
                    <Text class="text-row leading-[1.45] text-muted-foreground">What it did stays readable here. To go on, start the task again in a new copy.</Text>
                  </View>
                  <View class="flex-row">
                    <Button testID="copy-gone-again" label="Start this task again" onPress={startAgain} />
                  </View>
                </View>
              </If>
              <If when={!!failed() && !gone()}>
                <AfterFailure
                  failure={failed()!}
                  cloud={inCloud() && isAdmin()}
                  here={signsInHere()}
                  note={signinNote()}
                  busy={signingIn()}
                  onSignin={() => void signIn()}
                  onCheck={() => go({ name: "computer" })}
                  onAgain={sendAgain}
                  onRestart={startAgain}
                />
              </If>
              <If when={!!ciRefused(model()) && !!workspace() && !running() && !person()}>
                <View testID="ci-allow" class="gap-3 rounded-md border-2 border-attention p-4">
                  <View class="gap-1">
                    <Text class="text-body font-semibold text-foreground max-wide:text-input">{`Allow this CI change in ${ciRefused(model()) ?? ""}?`}</Text>
                    <Text class="text-row leading-[1.45] text-muted-foreground">
                      CI files run on GitHub with the repository's saved keys in reach. Allowing it lets this task push its CI change in the next hour, and runs the task once more to push. Nothing is pushed until you allow it.
                    </Text>
                  </View>
                  <If when={ciNote()}>
                    <Text testID="ci-allow-note" class="text-row text-muted-foreground">
                      {ciNote()}
                    </Text>
                  </If>
                  <View class="flex-row flex-wrap gap-2">
                    <Button testID="ci-allow-push" variant="primary" label="Allow and push" disabled={ciBusy()} onPress={() => void allowCi()} />
                  </View>
                </View>
              </If>
              <AppCard thread={props.id} running={model().task !== null} />
              <PullCards thread={props.id} links={links()} running={model().task !== null} onOpen={openLink} />
              <TaskSuggestions data={context.data()} onEdit={(d) => drafting.set(d)} onChanged={() => void context.load()} />
              <If when={blank() && connecting()}>
                <OnTheTrail testID="opening" text={connection() === "Connecting…" ? "Opening this task" : "Trying to reach this task again"} />
              </If>
              <If when={model().items.length === 0 && live() && !gettingReady()}>
                <Text class="py-8 text-center text-body text-muted-foreground">Nothing here yet. Send a message to start.</Text>
              </If>
            </View>
          </Scroll>
          </View>
          <If when={panel() && work.path() !== null}>
            <View class="absolute inset-0">
              <FileView view={work} backTo="Conversation" />
            </View>
          </If>
          </View>

          {/* Where you type, or the question that stands in its place; then how the task stands.
              Pinned to the bottom, above the keyboard and the home indicator. */}
          <View testID="composer-bar" class="gap-2 bg-background px-3 pt-2 wide:px-6" style={{ paddingBottom: 10 + (isWide() ? 0 : safeArea().bottom) }}>
            <View class="w-full max-w-[760px] gap-1 self-center">
          <If when={!panel()}>
            <WorkLine view={work} />
          </If>
          <ModFooter threadId={props.id} />
          <Each of={pendingTasks(model())} key={(task) => task.task_id}>
            {(task) => (
              <QueueRow
                testID={`pending-${task().task_id}`}
                label={`${task().sending ? "On its way" : "Queued"}: ${task().preview || task().task_id}`}
                text={task().preview || task().task_id}
                state={task().sending ? `${agent()} gets it at its next step` : "Queued"}
              >
                <If when={!task().sending && !person()}>
                  <If when={task().now && model().task !== null && online()}>
                    <Button testID={`now-${task().task_id}`} variant="ghost" size="sm" label="Send now" onPress={() => void sendNow(task().task_id)} />
                  </If>
                  <Button testID={`remove-${task().task_id}`} variant="ghost" size="sm" label="Remove" onPress={() => void removePending(task().task_id)} />
                </If>
              </QueueRow>
            )}
          </Each>
          <Each of={unsentRows()} key={(entry) => entry.key}>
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
          <FileChips of={files} />
          <If when={!!person()}>
            <View testID="their-task" class="gap-1 rounded-md bg-raised px-4 py-3">
              <Text class="text-body font-medium text-foreground max-wide:text-input">{`This is ${person()}'s task`}</Text>
              <Text class="text-row leading-[1.45] text-muted-foreground">
                {questionKey() ? `It asks: ${questions()[0]?.title ?? "a question"}. Only ${person()} can answer.` : `You can read along. Only ${person()} can write to it or answer what it asks.`}
              </Text>
            </View>
          </If>
          {() => (person() ? null : question())}
          <If when={!questionKey() && !person()}>
          <View class="gap-1 rounded-md bg-raised px-3 py-2">
            <View class="flex-row items-start">
              <Text class="w-5 pt-px font-mono text-row leading-[1.5] text-attention max-wide:text-input">❯</Text>
              <Input
                testID="composer"
                multiline
                value={draft()}
                onChange={(e) => {
                  draft.set(e.value);
                  typingTo(workspace(), e.value);
                }}
                placeholder={started() ? "Ask for the next change" : "Add something"}
                accessibilityLabel="Message"
                class="max-h-40 min-h-6 flex-1 text-body leading-[1.5] text-foreground placeholder:text-muted-foreground max-wide:text-input"
              />
            </View>
            <View class="flex-row items-center gap-1">
              <AttachButtons of={files} onNote={(text) => sendNote.set(text)} />
              <View class="flex-1" />
              <If when={platform.desktop}>
                <Text class="font-mono text-label text-muted-foreground">{`${keyLabel("session.send")} to send`}</Text>
              </If>
              <Button testID="send" variant="primary" size="sm" label="Send" onPress={() => void send().then(() => scroller?.scrollTo?.({ y: 1e7, animated: true }))} />
            </View>
          </View>
          </If>
          <If when={sendNote()}>
            <Text testID="send-note" class="px-1 text-meta text-muted-foreground">
              {sendNote()}
            </Text>
          </If>
          <View class="min-h-8 flex-row items-center gap-3 px-1">
            {/* The hound also says the connection by itself, for a screen reader. */}
            <View testID="connection" accessibilityLabel={connection()}>
              <MarkStrip />
            </View>
            <Text testID="standing" class={join("text-row", live() && waiting() ? "text-attention" : "text-muted-foreground")}>
              {standing()}
            </Text>
            <If when={connecting() && !blank()}>
              <Trail testID="connecting-trail" />
            </If>
            <View class="flex-1" />
            <If when={can("picks") && !person()}>
              <Picks threadId={props.id} session={model().states.session} awake={online()} agent={agent()} atNext={row()?.agent === "claude-code" && model().task !== null} />
            </If>
            {() =>
              model().task !== null && !person() ? (
                <Button testID="stop" size="sm" variant="ghost" label="Stop" disabled={stopping()} onPress={() => void stop()} />
              ) : (
                <Text class="text-row text-muted-foreground">{agent()}</Text>
              )
            }
          </View>
            </View>
          </View>
        </View>
        <If when={panel()}>
          <View testID="side-panel" class="w-[340px] shrink-0 border-l border-border">
            <WorkBody view={work} agent={agent()} now={now()} foot={foot()} />
          </View>
        </If>
      </View>
      <Editor draft={drafting()} onClose={() => drafting.set(null)} onSaved={() => void context.load()} />
      <Dialog open={deleting()} onClose={() => deleting.set(false)} title="Delete this task?" testID="delete-dialog">
        <Text class="text-body text-muted-foreground">
          {`Its messages and files sent to it are deleted for everyone${model().task !== null ? ", and its agent is stopped first" : ""}. Branches and pull requests on GitHub stay as they are.`}
        </Text>
        <If when={unpushed()}>
          <Text testID="delete-unpushed" class="text-body text-attention">It has no pull request yet, so work that wasn't pushed is lost.</Text>
        </If>
        <If when={!!ownCopy()}>
          <Text testID="delete-copy" class="text-body text-muted-foreground">Its own cloud copy is stopped and removed too. Its files, its backups and the sign-in copied into it are deleted for good.</Text>
        </If>
        <If when={deleteNote()}>
          <Text testID="delete-note" class="text-body text-destructive">{deleteNote()}</Text>
        </If>
        <ButtonRow class="justify-end">
          <Button testID="delete-cancel" label="Cancel" onPress={() => deleting.set(false)} />
          <Button testID="delete-confirm" variant="destructive" label="Delete" busy={deleteBusy()} disabled={deleteBusy()} onPress={() => void deleteTask()} />
        </ButtonRow>
      </Dialog>
    </View>
    <If when={paged()}>
      <View class="absolute inset-0">
        <WorkPage view={work} agent={agent()} now={now()} standing={standing()} waiting={waiting()} foot={foot()} />
      </View>
    </If>
    </View>
  );
}

const STOPPING = "Stopping…";
/** How long a new task's copy may take to be made and its agent to start, before the page says it is late. */
const READY_LIMIT_MS = 180_000;
/** How long the hub's own answer to a message that waits its turn may take, before the page goes by the queue. */
const ANSWER_MS = 3_000;

/** A step before the agent is at work: the trail runs beside it. */
const onItsWay = (step: Step | null) => !!step && ["sending", "waking", "connecting", "starting"].includes(step.key);

/** What a person can do after a run ended in an error: sign in again and send the message once more, or
 * start the task over in a new copy, which takes the new sign-in along; or only send it again. */
export function AfterFailure(props: {
  failure: Failure;
  /** Cloud work of an admin: its sign-in is made from here. */
  cloud: boolean;
  /** The task's own copy can be signed in, and goes on with what it has. */
  here: boolean;
  /** What came of the last press on Sign in again. */
  note?: string;
  busy?: boolean;
  onSignin: () => void;
  onCheck: () => void;
  onAgain: () => void;
  onRestart: () => void;
}) {
  const signin = () => props.failure.signin && props.cloud;
  return (
    <>
      <If when={signin()}>
        <View testID="signed-out" class="gap-3 rounded-md border-2 border-attention p-4">
          <View class="gap-1">
            <Text class="text-body font-semibold text-foreground max-wide:text-input">Sign in again to go on</Text>
            <Text class="text-row leading-[1.45] text-muted-foreground">
              {props.here ?
                "Sign in for this task, then send your message again: what it did so far is still there. For new tasks, sign in on Your computer too."
              : "Sign in once on your computer, then start this task again. It gets a new copy with the new sign-in."}
            </Text>
          </View>
          <View class="flex-row flex-wrap gap-2">
            <Button testID="signed-out-signin" variant="primary" label="Sign in again" disabled={props.busy === true} onPress={() => props.onSignin()} />
            <If when={props.here}>
              <Button testID="send-again" label="Send it again" onPress={() => props.onAgain()} />
            </If>
            <Button testID="signed-out-again" variant={props.here ? "ghost" : undefined} label="Start this task again" onPress={() => props.onRestart()} />
          </View>
          <If when={!!props.note}>
            <Text testID="signed-out-note" class="text-row text-foreground">{props.note ?? ""}</Text>
          </If>
        </View>
      </If>
      <If when={!signin() && props.failure.again === true}>
        <View class="flex-row flex-wrap gap-2">
          <Button testID="send-again" size="sm" label="Send it again" onPress={() => props.onAgain()} />
          <If when={props.failure.start === true && props.cloud}>
            <Button testID="not-started-signin" variant="ghost" size="sm" label="Check the sign-in" onPress={() => props.onCheck()} />
          </If>
        </View>
      </If>
    </>
  );
}

/** The task's current step (M7-018): what it is, for how long, and past its limit what is wrong. */
export function StepLine(props: { step: Step; now: number; live: boolean; busy: boolean; /** What came of the last press. */ note?: string; /** Not for a task of somebody else's. */ onRetry?: (s: Step) => void; /** Opens the page its sign-in is on. */ onSignin?: () => void }) {
  const label = () => (props.step.retry === "send" ? "Send again" : props.step.retry === "wake" ? "Wake it again" : "Stop the task");
  /** On its way, and not late: past its limit nothing moves, and the line says what is wrong. */
  const moving = () => props.live && !props.step.late && onItsWay(props.step);
  return (
    <View testID={`step-${props.step.key}`} class="gap-2">
      <View class="flex-row items-center gap-1">
        <View class="w-5">
          <StatusDot status={props.step.late || props.step.key === "waiting" ? "needs_you" : "working"} label={props.step.late ? "Late" : "Working"} />
        </View>
        <Text class={join("shrink text-body", props.step.late ? "text-attention" : "text-foreground")}>
          {props.step.text}
          <Text class="text-muted-foreground">{` · ${lasted(props.now - props.step.since)}`}</Text>
        </Text>
        <If when={moving()}>
          <Trail class="ml-1.5" />
        </If>
      </View>
      <If when={props.step.late}>
        <View testID="step-late" class="gap-2 pl-6">
          <Text class="text-row text-muted-foreground">{props.step.lateText ?? ""}</Text>
          <If when={!!props.step.retry && !!props.onRetry}>
            <View class="flex-row flex-wrap gap-2">
              <Button testID="step-retry" size="sm" label={label()} disabled={props.busy} onPress={() => props.onRetry?.(props.step)} />
              <If when={!!props.step.signin && !!props.onSignin}>
                <Button testID="step-signin" variant="ghost" size="sm" label="Check the sign-in" onPress={() => props.onSignin?.()} />
              </If>
            </View>
          </If>
          <If when={props.step.retry === "wake" && !!props.note}>
            <Text testID="step-note" class="text-row text-foreground">{props.note ?? ""}</Text>
          </If>
        </View>
      </If>
    </View>
  );
}

/** Cloud work before its agent begins: what has happened so far, from what the hub says. */
export function GettingReady(props: { copyOf?: string; awake: boolean; connected: boolean; agent: string }) {
  const steps = () => [
    { text: props.copyOf ? `Copying ${props.copyOf} and its files` : "Making this task's own copy", state: props.awake ? "done" : "now" },
    { text: "Connecting to it", state: props.connected ? "done" : props.awake ? "now" : "next" },
    { text: `Starting ${props.agent || "the agent"}`, state: props.connected ? "now" : "next" },
  ];
  return (
    <View testID="getting-ready" class="gap-2">
      <Each of={steps()} key={(step) => step.text}>
        {(step) => (
          <View class="flex-row items-center gap-1">
            <View class="w-5">
              <StatusDot status={step().state === "done" ? "done" : step().state === "now" ? "working" : "offline"} label={step().state === "done" ? "Done" : step().state === "now" ? "Working" : "Next"} />
            </View>
            <Text class={join("shrink text-body", step().state === "now" ? "text-foreground" : "text-muted-foreground")}>{step().text}</Text>
            <If when={step().state === "now"}>
              <Trail class="ml-1.5" />
            </If>
          </View>
        )}
      </Each>
      <Text class="pt-1 text-body text-muted-foreground">You can close this. It keeps going without you.</Text>
    </View>
  );
}

/** Under the steps and files: the task's pull requests, and where it runs. */
function WorkFoot(props: { links: ThreadLink[]; prName: (l: ThreadLink) => string; onOpen: (l: ThreadLink) => void; where: string; agent: string }) {
  return (
    <View testID="work-foot" class="mx-4 gap-1 border-t border-border py-2.5">
      <Each of={props.links} key={(l) => l.url}>
        {(l) => (
          <BaseButton onPress={() => props.onOpen(l())} accessibilityLabel={`Open ${props.prName(l())}`} class="flex-row items-center rounded-sm focus-visible:outline-2 focus-visible:outline-ring max-wide:min-h-11">
            <Text class="text-row text-link underline">{l().repo && l().number ? `${l().repo} #${l().number}` : props.prName(l())}</Text>
          </BaseButton>
        )}
      </Each>
      <Text class="text-meta text-muted-foreground">{[props.where, props.agent].filter(Boolean).join(" · ")}</Text>
    </View>
  );
}
