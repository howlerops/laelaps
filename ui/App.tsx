// Sprite Machine's own screens (plan rev 7, D3; ledger M7-009), one TSX app for the terminal
// (`sm ui`, in a Herdr pane), the hub's web page and a desktop window.
//
//   signed out:  hub address, then the email sign-in: an email address, "check your email", and
//                the link landing (`/signin#token=…`) or a pasted link
//   signed in:   Inbox (open approvals on every machine), Machines (and approving a computer's
//                `sm login` code), Sessions, one session's transcript with its approvals and a
//                composer (an outbox that survives going offline, the queued messages with Remove,
//                and Stop while a run is on), Members (invites for admins)
//
// The hub mails a sign-in link only to the one address it allows, so a redeemed link is that
// person's own sign-in: the session is stored at once, with no confirm step.

import { cleanup, mount, platform, Scroll, signal, Text, UrlScheme, View } from "nsh";
import { Button, Input } from "nsh/base";
import { Window } from "nsh/desktop";
import {
  ApiError,
  answer,
  clearSession,
  hub,
  load,
  type Machine,
  newId,
  normalizeHub,
  notice,
  pageOrigin,
  request,
  saveSession,
  type Session,
  session,
  setHub,
  signOut,
  socketUrl,
  type ThreadRow,
} from "./hub";
import { attachments } from "./attachments";
import { addressTarget, signinToken } from "./address";
import { clearOutbox, enqueue, flushOutbox, outbox, removeEntry, startOutbox } from "./outbox";
import { disablePush, enablePush, push, pushNote, refreshPush } from "./push";
import { apply, empty, type Envelope, type Item, lineOf, pendingTasks, type Transcript } from "./transcript";

type Route =
  | { name: "home"; tab: "inbox" | "machines" | "sessions" }
  | { name: "signin"; token: string }
  | { name: "device"; code: string }
  | { name: "thread"; id: string }
  | { name: "members" };

const route = signal<Route>({ name: "home", tab: "inbox" });
const ready = signal(false);
const POLL_MS = 5000;

/** What became of the last answer to an approval; kept after the approval leaves the list. */
const answered = signal("");
const go = (next: Route) => {
  answered.set("");
  route.set(next);
};

function Action(props: { label: string; onPress: () => void; disabled?: boolean; id?: string }) {
  return (
    <Button
      testID={props.id}
      disabled={props.disabled}
      onPress={props.onPress}
      style={{ paddingHorizontal: 12, paddingVertical: 6, borderWidth: 1, borderRadius: 6, borderColor: "#8c959f" }}
    >
      <Text>{props.label}</Text>
    </Button>
  );
}

function Heading(props: { text: string }) {
  return <Text style={{ fontWeight: "bold", fontSize: 18 }}>{props.text}</Text>;
}

// ---- signed out -------------------------------------------------------------------------------

function HubAddress() {
  const typed = signal("");
  const error = signal("");
  const save = async () => {
    const base = normalizeHub(typed());
    if (!base) {
      error.set("Enter the hub's address, like https://hub.example.com");
      return;
    }
    error.set("");
    await setHub(base);
  };
  return (
    <View style={{ gap: 8 }}>
      <Heading text="Connect to your hub" />
      <Text>The hub's address, the one `sm login --hub` uses.</Text>
      <Input testID="hub" value={typed()} onChange={(e) => typed.set(e.value)} onSubmit={save} placeholder="https://hub.example.com" />
      <If when={error()}>
        <Text>{error()}</Text>
      </If>
      <Action id="hub-save" label="Continue" onPress={save} />
    </View>
  );
}

/** What a failed sign-in call means to the person. */
export function signInFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Could not reach the hub. Check your connection and try again.";
  if (error.status === 400) return "Enter your email address.";
  if (error.status === 403) return "This email address has no account on this hub.";
  if (error.status === 410) return "This sign-in link is used or expired. Ask for a new one.";
  if (error.status === 429) return "Too many tries. Wait a minute, then try again.";
  if (error.status === 503) return "Email sign-in is not set up on this hub.";
  return "The hub refused that. Try again.";
}

/** Trades a sign-in token for a session and stores it. Resolves to an error to show, or "". */
async function redeem(token: string): Promise<string> {
  try {
    const granted = await request<Session>("POST", "/v1/auth/email/redeem", { body: { token }, auth: false });
    await saveSession(granted);
    notice.set("");
    return "";
  } catch (error) {
    return signInFailure(error);
  }
}

function SignIn() {
  const email = signal("");
  const sentTo = signal("");
  const status = signal("");
  const busy = signal(false);
  const pasted = signal("");
  const send = async () => {
    const address = email().trim();
    if (!address.includes("@")) {
      status.set("Enter your email address.");
      return;
    }
    busy.set(true);
    status.set("");
    notice.set("");
    try {
      await request("POST", "/v1/auth/email/start", { body: { email: address }, auth: false });
      sentTo.set(address);
    } catch (error) {
      status.set(signInFailure(error));
    }
    busy.set(false);
  };
  const usePasted = async () => {
    const token = signinToken(pasted());
    if (!token) {
      status.set("That is not a sign-in link.");
      return;
    }
    status.set("Signing in…");
    status.set(await redeem(token));
  };
  return (
    <View style={{ gap: 8 }}>
      <Heading text="Sign in" />
      <If when={notice()}>
        <Text>{notice()}</Text>
      </If>
      <Text>{`Hub: ${hub()}`}</Text>
      <If when={!sentTo()}>
        <View testID="signin-email" style={{ gap: 8 }}>
          <Input testID="email" value={email()} onChange={(e) => email.set(e.value)} onSubmit={send} placeholder="you@example.com" />
          <Action id="email-send" label="Email me a sign-in link" disabled={busy()} onPress={() => void send()} />
        </View>
      </If>
      <If when={sentTo()}>
        <View testID="signin-sent" style={{ gap: 8 }}>
          <Heading text="Check your email" />
          <Text>{`If ${sentTo()} may sign in to this hub, a sign-in link is on its way. It works once, for 15 minutes.`}</Text>
          <View style={{ flexDirection: "row", gap: 8 }}>
            <Action id="email-resend" label="Send again" disabled={busy()} onPress={() => void send()} />
            <Action
              id="email-change"
              label="Use a different email"
              onPress={() => {
                sentTo.set("");
                status.set("");
              }}
            />
          </View>
          <Text>Opened the email somewhere else? Paste the link here:</Text>
          <Input testID="signin-link" value={pasted()} onChange={(e) => pasted.set(e.value)} onSubmit={usePasted} placeholder="https://…/signin#token=…" />
          <Action id="signin-link-use" label="Sign in" onPress={() => void usePasted()} />
        </View>
      </If>
      <If when={status()}>
        <Text testID="signin-status">{status()}</Text>
      </If>
    </View>
  );
}

/** The sign-in link's landing (`/signin#token=…`): redeems the token, then the inbox. */
function SigningIn(props: { token: string }) {
  const status = signal("Signing you in…");
  const failed = signal(false);
  void redeem(props.token).then((problem) => {
    if (!problem) {
      go({ name: "home", tab: "inbox" });
      return;
    }
    failed.set(true);
    status.set(problem);
  });
  return (
    <View style={{ gap: 8 }}>
      <Heading text="Sign in" />
      <Text testID="signing-in">{status()}</Text>
      <If when={failed()}>
        <Action id="signin-again" label="Back to sign in" onPress={() => go({ name: "home", tab: "inbox" })} />
      </If>
    </View>
  );
}

type Pending = { user_code: string; requested_at: string; expires_at: string; ip?: string | null; country?: string | null };

/** The comparable form of a user code: upper case, letters and digits only. */
const plainCode = (code: string) => code.toUpperCase().replace(/[^A-Z0-9]/g, "");

/** Approve or deny a computer's `sm login` code (POST /v1/devices/lookup, /approve and /deny).
 * The code is never taken from a link alone: the person types the code their computer shows, sees
 * when and where the request came from, and only then can approve it. `linked` is the code the
 * opened address named, shown for comparison only. */
function ApproveDevice(props: { code: string }) {
  const code = signal("");
  const name = signal("");
  const status = signal("");
  const busy = signal(false);
  const pending = signal<Pending | null>(null);
  const failure = (error: unknown) => {
    const e = error instanceof ApiError ? error : null;
    return e?.status === 404
      ? "No computer is waiting with that code (unknown, expired or already answered)."
      : e?.status === 400
        ? "That code does not look right. It looks like ABCD-EFGH."
        : e?.status === 429
          ? "Too many tries. Wait a minute, then try again."
          : e?.status === 403
            ? "Your role does not allow that."
            : "Could not reach the hub. Try again.";
  };
  const check = async () => {
    const userCode = code().trim().toUpperCase();
    if (!userCode) {
      status.set("Type the code your computer shows.");
      return;
    }
    busy.set(true);
    status.set("");
    pending.set(null);
    try {
      pending.set(await request<Pending>("POST", "/v1/devices/lookup", { body: { user_code: userCode } }));
    } catch (error) {
      status.set(failure(error));
    }
    busy.set(false);
  };
  const answer = async (approve: boolean) => {
    const found = pending();
    if (!found) return;
    const machineName = name().trim() || "My computer";
    busy.set(true);
    status.set("");
    try {
      await request("POST", approve ? "/v1/devices/approve" : "/v1/devices/deny", {
        body: approve ? { user_code: found.user_code, name: machineName } : { user_code: found.user_code },
      });
      pending.set(null);
      code.set("");
      status.set(approve ? `Approved. ${machineName} connects in a few seconds.` : "Denied.");
    } catch (error) {
      status.set(failure(error));
    }
    busy.set(false);
  };
  const origin = (p: Pending) =>
    p.ip ? `from ${p.ip}${p.country ? ` (${p.country})` : ""}` : p.country ? `from ${p.country}` : "from an unknown address";
  const mismatch = () => {
    const found = pending();
    return !!found && !!props.code && plainCode(found.user_code) !== plainCode(props.code);
  };
  return (
    <View style={{ gap: 8 }}>
      <View style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
        <Action id="back" label="Back" onPress={() => go({ name: "home", tab: "machines" })} />
        <Heading text="Approve a computer" />
      </View>
      <If when={props.code}>
        <Text testID="device-linked">{`The link you opened names the code ${props.code}. Only approve it if your own computer shows that code.`}</Text>
      </If>
      <Text>Type the code `sm login` shows on your computer:</Text>
      <Input
        testID="device-code"
        value={code()}
        onChange={(e) => {
          code.set(e.value);
          pending.set(null);
        }}
        onSubmit={() => void check()}
        placeholder="ABCD-EFGH"
      />
      <If when={!pending()}>
        <Action id="device-check" label="Check code" disabled={busy()} onPress={() => void check()} />
      </If>
      <If when={!!pending()}>
        <View testID="device-pending" style={{ gap: 8 }}>
          <Text testID="device-origin">
            {`Code ${pending()?.user_code ?? ""}: requested ${pending()?.requested_at ?? ""} ${pending() ? origin(pending()!) : ""}. Open until ${pending()?.expires_at ?? ""}.`}
          </Text>
          <If when={mismatch()}>
            <Text testID="device-mismatch">This is not the code the link named. Make sure it is the one your computer shows.</Text>
          </If>
          <Text>A name for it:</Text>
          <Input testID="device-name" value={name()} onChange={(e) => name.set(e.value)} onSubmit={() => void answer(true)} placeholder="My computer" />
          <View style={{ flexDirection: "row", gap: 8 }}>
            <Action id="device-approve" label="Approve" disabled={busy()} onPress={() => void answer(true)} />
            <Action id="device-deny" label="Deny" disabled={busy()} onPress={() => void answer(false)} />
          </View>
        </View>
      </If>
      <If when={status()}>
        <Text testID="device-status">{status()}</Text>
      </If>
    </View>
  );
}

// ---- signed in --------------------------------------------------------------------------------

const machines = signal<Machine[]>([]);
const threads = signal<ThreadRow[]>([]);
const listError = signal("");

async function refresh(): Promise<void> {
  try {
    const [m, t] = await Promise.all([
      request<{ machines: Machine[] }>("GET", "/v1/machines"),
      request<{ threads: ThreadRow[] }>("GET", "/v1/threads"),
    ]);
    machines.set(m?.machines ?? []);
    threads.set(t?.threads ?? []);
    listError.set("");
  } catch (error) {
    if (error instanceof ApiError && error.status === 401) return;
    listError.set("Could not reach the hub. Retrying…");
  }
}

const machineName = (id: string) => machines().find((m) => m.machine_id === id)?.name ?? id;
const presenceOf = (id: string) => machines().find((m) => m.machine_id === id)?.presence?.state ?? "unknown";

/** One open approval with its options; the note says what happened to the answer. */
function Approval(props: { threadId: string; interruptId: string; title: string; options: { option_id: string; name: string }[] }) {
  const note = signal("");
  const busy = signal(false);
  const done = signal(false);
  return (
    <View style={{ gap: 4 }}>
      <Text>{props.title}</Text>
      <View style={{ flexDirection: "row", gap: 8 }}>
        <Each of={props.options}>
          {(option) => (
            <Action
              id={`answer-${props.interruptId}-${option().option_id}`}
              label={option().name}
              disabled={busy() || done()}
              onPress={async () => {
                if (busy() || done()) return;
                busy.set(true);
                note.set("Sending…");
                const said = await answer(props.threadId, props.interruptId, option());
                note.set(said);
                answered.set(said);
                done.set(!said.startsWith("Could not") && !said.startsWith("No connection"));
                busy.set(false);
                void refresh();
              }}
            />
          )}
        </Each>
      </View>
      <If when={note()}>
        <Text>{note()}</Text>
      </If>
    </View>
  );
}

function Inbox() {
  const waiting = () => threads().filter((t) => (t.pending_interrupts ?? []).length > 0);
  return (
    <View style={{ gap: 12 }}>
      <If when={waiting().length === 0}>
        <Text>Nothing needs you.</Text>
      </If>
      <Each of={waiting()} key={(t) => t.thread_id}>
        {(thread) => (
          <View style={{ gap: 4 }}>
            <Button testID={`open-${thread().thread_id}`} onPress={() => go({ name: "thread", id: thread().thread_id })}>
              <Text style={{ fontWeight: "bold" }}>{`${thread().title ?? thread().thread_id} on ${machineName(thread().machine_id)}`}</Text>
            </Button>
            <Each of={thread().pending_interrupts ?? []} key={(i) => i.interrupt_id}>
              {(interrupt) => (
                <Approval
                  threadId={thread().thread_id}
                  interruptId={interrupt().interrupt_id}
                  title={interrupt().title ?? "Approval"}
                  options={interrupt().options}
                />
              )}
            </Each>
          </View>
        )}
      </Each>
    </View>
  );
}

function Machines() {
  return (
    <View style={{ gap: 6 }}>
      <Action id="device" label="Approve a computer" onPress={() => go({ name: "device", code: "" })} />
      <If when={machines().length === 0}>
        <Text>No machines yet. Run `sm login` and `sm rc` on a computer.</Text>
      </If>
      <Each of={machines()} key={(m) => m.machine_id}>
        {(m) => (
          <Text>
            {`${m().name}: ${m().presence?.state ?? "unknown"}${
              m().capabilities?.harnesses?.length ? ` (${m().capabilities?.harnesses?.join(", ")})` : ""
            }`}
          </Text>
        )}
      </Each>
    </View>
  );
}

const STATUS: Record<string, string> = {
  idle: "idle",
  running: "running",
  needs_you: "needs you",
  done: "done",
  failed: "failed",
  cancelled: "cancelled",
};

function Sessions() {
  return (
    <View style={{ gap: 6 }}>
      <If when={threads().length === 0}>
        <Text>No sessions yet.</Text>
      </If>
      <Each of={threads()} key={(t) => t.thread_id}>
        {(t) => (
          <Button testID={`session-${t().thread_id}`} onPress={() => go({ name: "thread", id: t().thread_id })}>
            <Text>{`${t().title ?? t().thread_id} · ${machineName(t().machine_id)} (${presenceOf(t().machine_id)}) · ${STATUS[t().status] ?? t().status}`}</Text>
          </Button>
        )}
      </Each>
    </View>
  );
}

function Home(props: { tab: "inbox" | "machines" | "sessions" }) {
  void refresh();
  void refreshPush();
  const timer = setInterval(() => void refresh(), POLL_MS);
  cleanup(() => clearInterval(timer));
  const who = () => session()?.user?.display_name ?? "You";
  const org = () => session()?.org?.name ?? "";
  const tab = (name: "inbox" | "machines" | "sessions", label: string) => (
    <Action id={`tab-${name}`} label={props.tab === name ? `[${label}]` : label} onPress={() => go({ name: "home", tab: name })} />
  );
  const count = () => threads().reduce((n, t) => n + (t.pending_interrupts ?? []).length, 0);
  return (
    <View style={{ gap: 12, flex: 1 }}>
      <View style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
        <Heading text="Sprite Machine" />
        <Text>{org() ? `${who()} · ${org()}` : who()}</Text>
      </View>
      {/* Their own row: a long name or org would push them off a narrow screen. */}
      <View style={{ flexDirection: "row", gap: 8 }}>
        <Action id="members" label="Members" onPress={() => go({ name: "members" })} />
        <Action id="signout" label="Sign out" onPress={() => void clearOutbox().then(() => disablePush()).then(signOut)} />
      </View>
      <If when={push().supported && push().permission !== "denied"}>
        <View style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
          <If when={push().permission === "granted" && push().subscription}>
            <Text>Notifications on</Text>
            <Action id="notify-off" label="Turn off" onPress={() => void disablePush("Notifications are off.")} />
          </If>
          <If when={!(push().permission === "granted" && push().subscription)}>
            <Action id="notify" label="Enable notifications" onPress={() => void enablePush()} />
          </If>
        </View>
      </If>
      <If when={pushNote()}>
        <Text testID="push-note">{pushNote()}</Text>
      </If>
      <View style={{ flexDirection: "row", gap: 8 }}>
        {tab("inbox", count() ? `Inbox (${count()})` : "Inbox")}
        {tab("machines", "Machines")}
        {tab("sessions", "Sessions")}
      </View>
      <If when={listError()}>
        <Text>{listError()}</Text>
      </If>
      <If when={answered()}>
        <Text testID="answered">{answered()}</Text>
      </If>
      <Scroll style={{ flex: 1 }}>
        {props.tab === "inbox" ? <Inbox /> : props.tab === "machines" ? <Machines /> : <Sessions />}
      </Scroll>
    </View>
  );
}

function Thread(props: { id: string }) {
  const model = signal<Transcript>(empty());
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
        } else if (message.type === "live") connection.set("Live");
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
  const lines = () => model().items.filter((item: Item) => lineOf(item) !== null);
  return (
    <View style={{ gap: 8, flex: 1 }}>
      <View style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
        <Action id="back" label="Back" onPress={() => go({ name: "home", tab: "sessions" })} />
        <Heading text={title()} />
        <Text>{connection()}</Text>
      </View>
      <If when={answered()}>
        <Text testID="answered">{answered()}</Text>
      </If>
      <Scroll style={{ flex: 1 }}>
        <View style={{ gap: 4 }}>
          <Each of={lines()} key={(item) => item.id}>
            {(item) => (
              <View style={{ gap: 2 }}>
                <Text>{lineOf(item()) ?? ""}</Text>
                <If when={item().kind === "interrupt" && !item().outcome && (item().options ?? []).length > 0}>
                  <Approval threadId={props.id} interruptId={item().key} title="" options={item().options ?? []} />
                </If>
              </View>
            )}
          </Each>
        </View>
      </Scroll>
      <Each of={pendingTasks(model())} key={(task) => task.task_id}>
        {(task) => (
          <View testID={`pending-${task().task_id}`} style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
            <Text>{`Queued: ${task().preview || task().task_id}`}</Text>
            <Action id={`remove-${task().task_id}`} label="Remove" onPress={() => void removePending(task().task_id)} />
          </View>
        )}
      </Each>
      <Each of={waiting()} key={(entry) => entry.key}>
        {(entry) => (
          <View testID={`outbox-${entry().key}`} style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
            <Text>{entry().error ? `Not sent (${entry().error}): ${entry().preview}` : `Waiting to send: ${entry().preview}`}</Text>
            <Action id={`discard-${entry().key}`} label="Discard" onPress={() => void removeEntry(entry().key)} />
          </View>
        )}
      </Each>
      <Each of={files.list()} key={(file) => file.id}>
        {(file) => (
          <View testID={`attachment-${file().name}`} style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
            <Text>{`${file().name}: ${file().status === "uploading" ? "Uploading…" : file().status === "error" ? file().error ?? "failed" : "Ready"}`}</Text>
            <Action id={`unattach-${file().name}`} label="Remove" onPress={() => files.remove(file().id)} />
          </View>
        )}
      </Each>
      {/* A terminal has no system picker, so the terminal app offers no Attach or Photo. */}
      <If when={platform.idiom !== "terminal"}>
        <View style={{ flexDirection: "row", gap: 8 }}>
          <Action id="attach" label="Attach" onPress={() => void pick(false)} />
          <Action id="photo" label="Photo" onPress={() => void pick(true)} />
        </View>
      </If>
      <View style={{ flexDirection: "row", gap: 8 }}>
        <Input testID="composer" value={draft()} onChange={(e) => draft.set(e.value)} onSubmit={send} placeholder="Message" style={{ flex: 1 }} />
        <If when={model().task !== null}>
          <Action id="stop" label="Stop" disabled={stopping()} onPress={() => void stop()} />
        </If>
        <Action id="send" label="Send" onPress={send} />
      </View>
      <If when={sendNote()}>
        <Text>{sendNote()}</Text>
      </If>
    </View>
  );
}

/** On the web, the screen the page's address names (address.ts). A sign-in token is used once, so
 * the address is set back to the page's own at once (the token leaves the address bar and history). */
function openAddress(): void {
  if (platform.os !== "web") return;
  const address = UrlScheme.url();
  const target = addressTarget(address);
  if (!target) return;
  if (target.kind === "signin" || target.kind === "device") {
    const origin = pageOrigin(address);
    if (origin) UrlScheme.setUrl(`${origin}/`);
  }
  if (target.kind === "signin") {
    if (target.token) go({ name: "signin", token: target.token });
    else notice.set("That sign-in link is not complete. Ask for a new one.");
  } else if (target.kind === "device") {
    go({ name: "device", code: target.code });
  } else if (target.kind === "thread") {
    go({ name: "thread", id: target.id });
  } else if (target.kind === "members") {
    if (session()) go({ name: "members" });
  }
}

// ---- members ----------------------------------------------------------------------------------
// The members screen (client-api.md §5.9, ported from web/src/sessions.js): everyone sees the
// list; an admin also invites by GitHub login, revokes open invites, changes roles and removes
// members. The hub enforces every rule (never above your own role, never yourself); the screen
// only hides what would be refused.

const ROLES = ["viewer", "member", "admin", "owner"];
const rank = (role: string | undefined) => ROLES.indexOf(role ?? "");

type Member = { user_id: string; display_name?: string; github_login?: string; role: string };
type Invite = { id: string; github_login: string; role: string };

export function membersFailure(error: unknown): string {
  if (!(error instanceof ApiError)) return "Could not reach the hub. Try again.";
  if (error.status === 403) return "Your role does not allow that.";
  if (error.status === 409) return "That GitHub account is already a member or has an open invite.";
  if (error.status === 404) return "That member or invite is gone. The list was refreshed.";
  if (error.status === 400) return "That is not a valid GitHub login.";
  return "The hub refused that. Try again.";
}

function Members() {
  const me = session();
  const myRank = rank(me?.role);
  const admin = myRank >= rank("admin");
  const myId = me?.user?.id;
  const list = signal<Member[]>([]);
  const invites = signal<Invite[]>([]);
  const message = signal("");
  const login = signal("");
  const inviteRole = signal("member");
  const armed = signal("");
  let alive = true;
  cleanup(() => {
    alive = false;
  });
  const load = async () => {
    try {
      const [m, i] = await Promise.all([
        request<{ members: Member[] }>("GET", "/v1/members"),
        admin ? request<{ invites: Invite[] }>("GET", "/v1/invites") : Promise.resolve(null),
      ]);
      if (!alive) return;
      list.set(m?.members ?? []);
      if (i) invites.set(i.invites ?? []);
    } catch (error) {
      if (alive && !(error instanceof ApiError && error.status === 401)) message.set("Could not load the members. Try again.");
    }
  };
  const run = async (call: () => Promise<unknown>) => {
    message.set("");
    try {
      await call();
    } catch (error) {
      message.set(membersFailure(error));
    }
    armed.set("");
    await load();
  };
  const sendInvite = () => {
    const value = login().trim().replace(/^@/, "");
    if (!value) return;
    void run(async () => {
      await request("POST", "/v1/invites", { body: { github_login: value, role: inviteRole() } });
      login.set("");
    });
  };
  const offered = ROLES.filter((r) => rank(r) <= myRank);
  void load();
  return (
    <View style={{ gap: 8, flex: 1 }}>
      <View style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
        <Action id="back" label="Back" onPress={() => go({ name: "home", tab: "inbox" })} />
        <Heading text="Members" />
        <Text>{me?.org?.name ?? ""}</Text>
      </View>
      <If when={message()}>
        <Text testID="members-message">{message()}</Text>
      </If>
      <Scroll style={{ flex: 1 }}>
        <View style={{ gap: 8 }}>
          <Each of={list()} key={(m) => m.user_id}>
            {(m) => {
              const name = () => m().display_name || m().user_id;
              const manageable = () => admin && m().user_id !== myId && rank(m().role) <= myRank;
              return (
                <View style={{ gap: 4 }}>
                  <Text testID={`member-${m().user_id}`}>
                    {`${name()}${m().github_login ? ` @${m().github_login}` : ""} · ${m().role}`}
                  </Text>
                  <If when={manageable()}>
                    <View style={{ flexDirection: "row", gap: 8 }}>
                      <Each of={offered}>
                        {(role) => (
                          <Action
                            id={`role-${m().user_id}-${role()}`}
                            label={role() === m().role ? `[${role()}]` : role()}
                            disabled={role() === m().role}
                            onPress={() =>
                              void run(() =>
                                request("PATCH", `/v1/members/${encodeURIComponent(m().user_id)}`, { body: { role: role() } }),
                              )
                            }
                          />
                        )}
                      </Each>
                      <If when={armed() !== m().user_id}>
                        <Action id={`remove-${m().user_id}`} label="Remove" onPress={() => armed.set(m().user_id)} />
                      </If>
                    </View>
                  </If>
                  {/* Removing takes a second, separate press: its own button on its own row, so a
                      quick second click on Remove cannot confirm it. */}
                  <If when={manageable() && armed() === m().user_id}>
                    <View style={{ flexDirection: "row", gap: 8 }}>
                      <Action
                        id={`confirm-remove-${m().user_id}`}
                        label={`Confirm remove ${name()}`}
                        onPress={() => void run(() => request("DELETE", `/v1/members/${encodeURIComponent(m().user_id)}`))}
                      />
                      <Action id={`cancel-remove-${m().user_id}`} label="Cancel" onPress={() => armed.set("")} />
                    </View>
                  </If>
                </View>
              );
            }}
          </Each>
          <If when={admin}>
            <View style={{ gap: 6 }}>
              <Heading text="Invite by GitHub login" />
              <Input testID="invite-login" value={login()} onChange={(e) => login.set(e.value)} onSubmit={sendInvite} placeholder="GitHub login" />
              <View style={{ flexDirection: "row", gap: 8 }}>
                <Each of={offered.filter((r) => r !== "owner")}>
                  {(role) => (
                    <Action
                      id={`invite-role-${role()}`}
                      label={inviteRole() === role() ? `[${role()}]` : role()}
                      onPress={() => inviteRole.set(role())}
                    />
                  )}
                </Each>
              </View>
              <Action id="invite-send" label="Send invite" onPress={sendInvite} />
              <If when={invites().length > 0}>
                <Heading text="Open invites" />
              </If>
              <Each of={invites()} key={(i) => i.id}>
                {(invite) => (
                  <View style={{ flexDirection: "row", gap: 8, alignItems: "center" }}>
                    <Text testID={`invite-${invite().github_login}`}>{`@${invite().github_login} invited as ${invite().role}`}</Text>
                    <Action
                      id={`revoke-${invite().github_login}`}
                      label="Revoke"
                      onPress={() => void run(() => request("DELETE", `/v1/invites/${encodeURIComponent(invite().id)}`))}
                    />
                  </View>
                )}
              </Each>
            </View>
          </If>
          <If when={!admin}>
            <Text>Only admins can invite or change members.</Text>
          </If>
        </View>
      </Scroll>
    </View>
  );
}

function App() {
  void load().then(() => {
    openAddress();
    ready.set(true);
  });
  // Queued messages go out every few seconds while any wait; a 401 leaves them for the next sign-in.
  const stopOutbox = startOutbox();
  cleanup(stopOutbox);
  return (
    <View style={{ flex: 1, padding: 16 }}>
      {() => {
        if (!ready()) return <Text>Loading…</Text>;
        if (!hub()) return <HubAddress />;
        const r = route();
        if (r.name === "signin") return <SigningIn token={r.token} />;
        if (!session()) return <SignIn />;
        if (r.name === "device") return <ApproveDevice code={r.code} />;
        if (r.name === "thread") return <Thread id={r.id} />;
        if (r.name === "members") return <Members />;
        return <Home tab={r.tab} />;
      }}
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);

// Used by the tests' sign-out path.
export { clearSession };
