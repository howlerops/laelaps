// Sprite Machine's own screens (plan rev 7, D3; ledger M7-009), one TSX app for the terminal
// (`sm ui`, in a Herdr pane), the hub's web page and a desktop window. The look and arrangement
// follow docs/ux/standard.md: tokens in theme.json, components in components/, the layout's
// defaults in config/defaults.ts.
//
//   signed out:  hub address (native), then the email sign-in: an email address, "check your
//                email", and the link landing (`/signin#token=…`) or a pasted link (screens/SignIn)
//   signed in:   the shell (components/Shell): on wide screens a sidebar (Needs you, each machine
//                with its sessions, Settings and the account) beside the main pane; on phones the
//                grouped home lists and one page at a time. Pages: a session's transcript with its
//                approvals and a composer (an outbox that survives going offline, the queued
//                messages with Remove, and Stop while a run is on), approving a computer's
//                `sm login` code, Members (invites for admins) and Settings.

// Geist and Geist Mono (SIL OFL 1.1, fonts/OFL.txt), the theme's font-sans and font-mono: imported
// for their side effect, so each face ships with the app and registers before the first frame.
import "./fonts/Geist-Regular.woff2";
import "./fonts/Geist-Medium.woff2";
import "./fonts/Geist-SemiBold.woff2";
import "./fonts/GeistMono-Regular.woff2";
import "./fonts/GeistMono-Medium.woff2";
import { cleanup, computed, keymap, mount, platform, Scroll, signal, Text, UrlScheme, View } from "nsh";
import { Input } from "nsh/base";
import { Window } from "nsh/desktop";
import {
  AppShell,
  Button,
  ButtonRow,
  CommandPalette,
  Field,
  isWide,
  Meta,
  Mono,
  PaneBody,
  PaneHeader,
  type PaletteCommand,
  SectionLabel,
} from "./components";
import { loadSettings, setAppearance } from "./config/ui";
import { ApiError, clearSession, hub, load, newId, notice, pageOrigin, request, session, signOut, socketUrl } from "./hub";
import { attachments } from "./attachments";
import { addressTarget } from "./address";
import { clearOutbox, enqueue, flushOutbox, outbox, removeEntry, startOutbox } from "./outbox";
import { disablePush, refreshPush } from "./push";
import { apply, empty, type Envelope, type Item, lineOf, pendingTasks, type Transcript } from "./transcript";
import { answered, go, machineName, refresh, route, threads, titleOf } from "./store";
import { Approval } from "./screens/Approval";
import { HomeSidebar, MainHome, PhoneHome } from "./screens/Home";
import { Settings } from "./screens/Settings";
import { HubAddress, SignIn, SigningIn } from "./screens/SignIn";

export { signInFailure } from "./screens/SignIn";

const ready = signal(false);
/** The sign-in link being redeemed, if any: only this part of the route decides signed-out screens, so
 * moving between signed-in pages keeps the shell. */
const landing = computed(() => {
  const r = route();
  return r.name === "signin" ? r.token : "";
});
const POLL_MS = 5000;

const signOutNow = () => void clearOutbox().then(() => disablePush()).then(signOut);

// ---- approve a computer -----------------------------------------------------------------------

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
    <View class="flex-1">
      <PaneHeader title="Approve a computer" onBack={() => go({ name: "home" })} />
      <PaneBody measure="form">
        <If when={props.code}>
          <Text testID="device-linked" class="text-body text-attention">
            {`The link you opened names the code ${props.code}. Only approve it if your own computer shows that code.`}
          </Text>
        </If>
        <Field
          testID="device-code"
          label="The code `sm login` shows on your computer"
          value={code()}
          onChange={(v) => {
            code.set(v);
            pending.set(null);
          }}
          onSubmit={() => void check()}
          placeholder="ABCD-EFGH"
          mono
        />
        <If when={!pending()}>
          <ButtonRow>
            <Button testID="device-check" variant="primary" label="Check code" disabled={busy()} onPress={() => void check()} />
          </ButtonRow>
        </If>
        <If when={!!pending()}>
          <View testID="device-pending" class="gap-4">
            <View class="gap-1 rounded-lg bg-card p-4">
              <Text testID="device-origin" class="text-body text-muted-foreground">
                {`Code ${pending()?.user_code ?? ""}: requested ${pending()?.requested_at ?? ""} ${pending() ? origin(pending()!) : ""}. Open until ${pending()?.expires_at ?? ""}.`}
              </Text>
            </View>
            <If when={mismatch()}>
              <Text testID="device-mismatch" class="text-body text-attention">
                This is not the code the link named. Make sure it is the one your computer shows.
              </Text>
            </If>
            <Field
              testID="device-name"
              label="A name for it"
              value={name()}
              onChange={(v) => name.set(v)}
              onSubmit={() => void answer(true)}
              placeholder="My computer"
            />
            <ButtonRow>
              <Button testID="device-deny" label="Deny" disabled={busy()} onPress={() => void answer(false)} />
              <Button testID="device-approve" variant="primary" label="Approve" disabled={busy()} onPress={() => void answer(true)} />
            </ButtonRow>
          </View>
        </If>
        <If when={status()}>
          <Text testID="device-status" class="text-body text-muted-foreground">
            {status()}
          </Text>
        </If>
      </PaneBody>
    </View>
  );
}

// ---- one session ------------------------------------------------------------------------------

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
  const where = () => {
    const row = threads().find((t) => t.thread_id === props.id);
    return row ? [row.workspace, machineName(row.machine_id)].filter(Boolean).join(" · ") : "";
  };
  return (
    <View class="flex-1">
      <PaneHeader
        title={title()}
        subtitle={where()}
        onBack={() => go({ name: "home" })}
        trailing={<Text class="text-meta text-muted-foreground">{connection()}</Text>}
      />
      <If when={answered()}>
        <Text testID="answered" class="px-4 pt-2 text-meta text-muted-foreground wide:px-6">
          {answered()}
        </Text>
      </If>
      <Scroll class="flex-1">
        <View class="w-full max-w-[760px] gap-1 p-4 wide:px-6">
          <Each of={lines()} key={(item) => item.id}>
            {(item) => (
              <View class="gap-2 py-0.5">
                <Mono>{lineOf(item()) ?? ""}</Mono>
                <If when={item().kind === "interrupt" && !item().outcome && (item().options ?? []).length > 0}>
                  <View class="rounded-lg border border-border bg-card p-3">
                    <Approval threadId={props.id} interruptId={item().key} title="" options={item().options ?? []} />
                  </View>
                </If>
              </View>
            )}
          </Each>
        </View>
      </Scroll>
      <View class="gap-2 border-t border-border px-4 py-3 wide:px-6">
        <Each of={pendingTasks(model())} key={(task) => task.task_id}>
          {(task) => (
            <View testID={`pending-${task().task_id}`} class="flex-row items-center gap-2">
              <Text class="flex-1 text-meta text-muted-foreground">{`Queued: ${task().preview || task().task_id}`}</Text>
              <Button testID={`remove-${task().task_id}`} variant="ghost" size="sm" label="Remove" onPress={() => void removePending(task().task_id)} />
            </View>
          )}
        </Each>
        <Each of={waiting()} key={(entry) => entry.key}>
          {(entry) => (
            <View testID={`outbox-${entry().key}`} class="flex-row items-center gap-2">
              <Text class="flex-1 text-meta text-muted-foreground">
                {entry().error ? `Not sent (${entry().error}): ${entry().preview}` : `Waiting to send: ${entry().preview}`}
              </Text>
              <Button testID={`discard-${entry().key}`} variant="ghost" size="sm" label="Discard" onPress={() => void removeEntry(entry().key)} />
            </View>
          )}
        </Each>
        <Each of={files.list()} key={(file) => file.id}>
          {(file) => (
            <View testID={`attachment-${file().name}`} class="flex-row items-center gap-2">
              <Text class="flex-1 text-meta text-muted-foreground">
                {`${file().name}: ${file().status === "uploading" ? "Uploading…" : file().status === "error" ? file().error ?? "failed" : "Ready"}`}
              </Text>
              <Button testID={`unattach-${file().name}`} variant="ghost" size="sm" label="Remove" onPress={() => files.remove(file().id)} />
            </View>
          )}
        </Each>
        <View class="flex-row items-center gap-2">
          <Input
            testID="composer"
            value={draft()}
            onChange={(e) => draft.set(e.value)}
            onSubmit={send}
            placeholder="Message"
            accessibilityLabel="Message"
            class="h-9 flex-1 rounded-md border border-border bg-raised px-3 font-mono text-row text-foreground placeholder:text-muted-foreground focus:border-border-strong max-wide:h-11 max-wide:text-input"
          />
          <If when={model().task !== null}>
            <Button testID="stop" size="sm" label="Stop" disabled={stopping()} onPress={() => void stop()} />
          </If>
          <Button testID="send" variant="primary" size="sm" label="Send" onPress={send} />
        </View>
        {/* A terminal has no system picker, so the terminal app offers no Attach or Photo. */}
        <If when={platform.idiom !== "terminal"}>
          <ButtonRow>
            <Button testID="attach" variant="ghost" size="sm" label="Attach" onPress={() => void pick(false)} />
            <Button testID="photo" variant="ghost" size="sm" label="Photo" onPress={() => void pick(true)} />
          </ButtonRow>
        </If>
        <If when={sendNote()}>
          <Text class="text-meta text-muted-foreground">{sendNote()}</Text>
        </If>
      </View>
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
    <View class="flex-1">
      <PaneHeader title="Members" subtitle={me?.org?.name ?? ""} onBack={() => go({ name: "home" })} />
      <PaneBody>
        <If when={message()}>
          <Text testID="members-message" class="text-body text-attention">
            {message()}
          </Text>
        </If>
        <View class="overflow-hidden rounded-lg bg-card">
          <Each of={list()} key={(m) => m.user_id}>
            {(m) => {
              const name = () => m().display_name || m().user_id;
              const manageable = () => admin && m().user_id !== myId && rank(m().role) <= myRank;
              return (
                <View class="gap-2 border-t border-border px-4 py-3 first:border-t-0">
                  <Text testID={`member-${m().user_id}`} class="text-body text-foreground">
                    {`${name()}${m().github_login ? ` @${m().github_login}` : ""} · ${m().role}`}
                  </Text>
                  <If when={manageable()}>
                    <ButtonRow>
                      <Each of={offered}>
                        {(role) => (
                          <Button
                            testID={`role-${m().user_id}-${role()}`}
                            size="sm"
                            variant={role() === m().role ? "primary" : "secondary"}
                            selected={role() === m().role}
                            label={role()}
                            disabled={role() === m().role}
                            onPress={() =>
                              void run(() => request("PATCH", `/v1/members/${encodeURIComponent(m().user_id)}`, { body: { role: role() } }))
                            }
                          />
                        )}
                      </Each>
                      <If when={armed() !== m().user_id}>
                        <Button testID={`remove-${m().user_id}`} variant="ghost" size="sm" label="Remove" onPress={() => armed.set(m().user_id)} />
                      </If>
                    </ButtonRow>
                  </If>
                  {/* Removing takes a second, separate press: its own button on its own row, so a
                      quick second click on Remove cannot confirm it. Phase 2 makes it a dialog. */}
                  <If when={manageable() && armed() === m().user_id}>
                    <ButtonRow>
                      <Button
                        testID={`confirm-remove-${m().user_id}`}
                        variant="destructive"
                        size="sm"
                        label={`Confirm remove ${name()}`}
                        onPress={() => void run(() => request("DELETE", `/v1/members/${encodeURIComponent(m().user_id)}`))}
                      />
                      <Button testID={`cancel-remove-${m().user_id}`} size="sm" label="Cancel" onPress={() => armed.set("")} />
                    </ButtonRow>
                  </If>
                </View>
              );
            }}
          </Each>
        </View>
        <If when={admin}>
          <View class="gap-3">
            <SectionLabel>Invite by GitHub login</SectionLabel>
            <Field testID="invite-login" value={login()} onChange={(v) => login.set(v)} onSubmit={sendInvite} placeholder="GitHub login" />
            <ButtonRow>
              <Each of={offered.filter((r) => r !== "owner")}>
                {(role) => (
                  <Button
                    testID={`invite-role-${role()}`}
                    size="sm"
                    variant={inviteRole() === role() ? "primary" : "secondary"}
                    selected={inviteRole() === role()}
                    label={role()}
                    onPress={() => inviteRole.set(role())}
                  />
                )}
              </Each>
            </ButtonRow>
            <ButtonRow>
              <Button testID="invite-send" variant="primary" label="Send invite" onPress={sendInvite} />
            </ButtonRow>
            <If when={invites().length > 0}>
              <SectionLabel>Open invites</SectionLabel>
            </If>
            <Each of={invites()} key={(i) => i.id}>
              {(invite) => (
                <View class="flex-row items-center gap-2">
                  <Text testID={`invite-${invite().github_login}`} class="flex-1 text-body text-foreground">
                    {`@${invite().github_login} invited as ${invite().role}`}
                  </Text>
                  <Button
                    testID={`revoke-${invite().github_login}`}
                    variant="ghost"
                    size="sm"
                    label="Revoke"
                    onPress={() => void run(() => request("DELETE", `/v1/invites/${encodeURIComponent(invite().id)}`))}
                  />
                </View>
              )}
            </Each>
          </View>
        </If>
        <If when={!admin}>
          <Meta>Only admins can invite or change members.</Meta>
        </If>
      </PaneBody>
    </View>
  );
}

// ---- the signed-in shell ----------------------------------------------------------------------

/** The page for the route: the main pane on wide screens, the whole screen on phones. */
function Page() {
  const r = route();
  if (r.name === "device") return <ApproveDevice code={r.code} />;
  if (r.name === "thread") return <Thread id={r.id} />;
  if (r.name === "members") return <Members />;
  if (r.name === "settings") return <Settings onSignOut={signOutNow} />;
  return isWide() ? <MainHome /> : <PhoneHome onSignOut={signOutNow} />;
}

function SignedIn() {
  void refresh();
  void refreshPush();
  const timer = setInterval(() => void refresh(), POLL_MS);
  cleanup(() => clearInterval(timer));
  const palette = signal(false);
  cleanup(keymap.bind("mod+k", () => palette.set(!palette())));
  const commands = (): PaletteCommand[] => [
    ...threads().map((t) => ({
      id: `thread:${t.thread_id}`,
      label: titleOf(t),
      keywords: [machineName(t.machine_id)],
      group: "Sessions",
      run: () => go({ name: "thread", id: t.thread_id }),
    })),
    { id: "home", label: "Go home", group: "Actions", run: () => go({ name: "home" }) },
    { id: "device", label: "Add a computer", group: "Actions", run: () => go({ name: "device", code: "" }) },
    { id: "members", label: "Members", group: "Actions", run: () => go({ name: "members" }) },
    { id: "settings", label: "Settings", group: "Actions", run: () => go({ name: "settings" }) },
    { id: "appearance-dark", label: "Appearance: dark", group: "Actions", keywords: ["theme"], run: () => void setAppearance("dark") },
    { id: "appearance-light", label: "Appearance: light", group: "Actions", keywords: ["theme"], run: () => void setAppearance("light") },
    { id: "appearance-system", label: "Appearance: system", group: "Actions", keywords: ["theme"], run: () => void setAppearance("system") },
    { id: "signout", label: "Sign out", group: "Actions", run: signOutNow },
  ];
  return (
    <AppShell
      sidebar={() => <HomeSidebar onPalette={() => palette.set(true)} onSignOut={signOutNow} />}
      main={() => <>{() => Page()}</>}
      narrow={() => <>{() => Page()}</>}
      overlays={<CommandPalette open={palette()} onClose={() => palette.set(false)} commands={commands()} />}
    />
  );
}

function App() {
  void loadSettings();
  void load().then(() => {
    openAddress();
    ready.set(true);
  });
  // Queued messages go out every few seconds while any wait; a 401 leaves them for the next sign-in.
  const stopOutbox = startOutbox();
  cleanup(stopOutbox);
  return (
    <View class="flex-1 bg-background font-sans text-foreground">
      {() => {
        if (!ready()) return <Meta class="p-4">Loading…</Meta>;
        if (!hub()) return <HubAddress />;
        if (landing()) return <SigningIn token={landing()} />;
        if (!session()) return <SignIn />;
        return <SignedIn />;
      }}
    </View>
  );
}

mount(() => <Window id="main">{App}</Window>);

// Used by the tests' sign-out path.
export { clearSession };
