// A workspace's terminal, line by line (M7-012a; client-api.md §5.18 Terminal, docs/ops/harness-login.md
// "Your steps"): enough for Claude Code's own sign-in from a phone, and the other agents' (M4-009a,
// docs/ops/agents-in-workspaces.md). It opens one of the hub's fixed programs (`login`,
// `setup-token`, `status`, `codex-login`, `codex-status`, `omp-login`, `teumi-login`,
// `teumi-status`) with a one-use ticket, shows the output as plain text
// (ui/terminal.ts applies and drops the escape sequences), turns the URLs Claude Code prints into
// links that open in the browser, and sends what is typed in one line, then Return.
//
// Frames (workers/workspace/src/terminal.ts): the server sends output as binary frames and, last,
// `{"t":"exit","code":N}` as text before it closes. The app sends text frames only:
// `{"t":"in","data":"..."}`. The typed line and its Return go as two frames, so Claude Code's input
// reads the Return as a key, not as part of a paste. Closing the socket ends the program, so a
// closed terminal is opened again only by a press: it starts the program anew.
//
// Opened from New workspace's sign-ins (M7-012c, `back: "new-workspace"`), its back button, and the
// program's end, return there instead of to the workspace's page.
//
// Nothing here keeps or logs what passes: the screen holds the output while it is open, and the
// typed line is cleared once it is sent. `setup-token` never shows the token it saves.

import { cleanup, openUrl, platform, safeArea, Scroll, signal, Text, View } from "nsh";
import { Button as BaseButton, Input } from "nsh/base";
import { Button, ButtonRow, isWide, Note, PaneHeader } from "../components";
import { getWorkspace, type TerminalProgram, terminalTicket, terminalUrl, workspaceFailure } from "../hub";
import { go } from "../store";
import { blankScreen, exitCode, feed, inputFrames, keyFrame, screenLinks, segments, shortUrl } from "../terminal";

const TITLE: Record<TerminalProgram, string> = {
  login: "Sign in to Claude",
  "setup-token": "Save sign-in for tasks",
  status: "Sign-in status",
  "codex-login": "Sign in to Codex",
  "codex-status": "Codex sign-in status",
  "omp-login": "Sign in to oh-my-pi",
  "teumi-login": "Sign in to Teumi",
  "teumi-status": "Teumi sign-in status",
};

/** The other agents' device sign-in (M4-009a): a link and a one-time code, entered on OpenAI's page. */
const DEVICE_HELP =
  "prints a sign-in link and a one-time code. Open the link, sign in with your ChatGPT account and enter the code there; this terminal finishes by itself. The sign-in stays in this workspace.";

const HELP: Record<TerminalProgram, string> = {
  login: "Claude Code prints a sign-in link. Open it, sign in with your Claude account, and if the page shows a code, paste it below and press Send.",
  "setup-token":
    "Claude Code prints a sign-in link. Open it, sign in with your Claude account and approve, then paste the code it shows below and press Send. Laelaps saves the sign-in in this workspace for tasks and for new workspaces that copy it; it is never shown here.",
  status: "Which sign-in Claude Code uses in this workspace, and until when.",
  "codex-login": `Codex ${DEVICE_HELP}`,
  "codex-status": "Whether Codex is signed in in this workspace.",
  "omp-login": `oh-my-pi ${DEVICE_HELP}`,
  "teumi-login": `Teumi ${DEVICE_HELP}`,
  "teumi-status": "Which providers Teumi is signed in to in this workspace, keys masked.",
};

/** The titles of the two programs New workspace's sign-ins open (M7-012c). */
const SIGNIN_TITLE: Partial<Record<TerminalProgram, string>> = {
  "setup-token": "Sign in to Claude",
  "codex-login": "Sign in with ChatGPT",
};
/** How long after a sign-in finishes the terminal goes back to New workspace by itself. */
const BACK_AFTER_MS = 1500;

/** Keys a phone keyboard has no way to type: Claude Code's menus take arrows and Return. */
const KEYS: { id: string; label: string; name: string; keys: string }[] = [
  { id: "up", label: "↑", name: "Up arrow", keys: "\x1b[A" },
  { id: "down", label: "↓", name: "Down arrow", keys: "\x1b[B" },
  { id: "return", label: "Return", name: "Return", keys: "\r" },
];
/** How long after the typed text its Return goes. */
const RETURN_AFTER_MS = 120;

/** One line of output; its URLs are links that open in the browser. */
function Line(props: { text: string }) {
  return (
    <>
      {() => {
        const text = props.text.trimEnd();
        const parts = segments(text);
        if (!parts.some((p) => p.url)) {
          return <Text class="font-mono text-row leading-[1.5] text-foreground">{text || " "}</Text>;
        }
        return (
          <View class="flex-row flex-wrap items-baseline">
            <Each of={parts}>
              {(part) =>
                part().url ? (
                  <BaseButton
                    accessibilityLabel={`Open ${part().url}`}
                    onPress={() => void openUrl(part().url!).catch(() => {})}
                    class="rounded-sm focus-visible:outline-2 focus-visible:outline-ring"
                  >
                    <Text class="font-mono text-row leading-[1.5] text-foreground underline">{part().text}</Text>
                  </BaseButton>
                ) : (
                  <Text class="font-mono text-row leading-[1.5] text-foreground">{part().text}</Text>
                )
              }
            </Each>
          </View>
        );
      }}
    </>
  );
}

export function Terminal(props: { id: string; program: TerminalProgram; back?: "new-workspace" }) {
  let scroller: { scrollTo?: (o: { y?: number; animated?: boolean }) => void } | null = null;
  const screen = signal(blankScreen());
  const open = signal(false);
  const state = signal("Connecting…");
  const problem = signal("");
  const draft = signal("");
  const name = signal("");
  /** The program ended: from New workspace, the way back is offered (and taken on a clean end). */
  const ended = signal(false);
  const leave = () => (props.back === "new-workspace" ? go({ name: "new-workspace" }) : go({ name: "workspace", id: props.id }));
  let socket: WebSocket | null = null;
  let stopped = false;
  const timers = new Set<ReturnType<typeof setTimeout>>();
  cleanup(() => {
    stopped = true;
    for (const t of timers) clearTimeout(t);
    socket?.close();
  });
  void getWorkspace(props.id)
    .then((w) => {
      if (!stopped) name.set(w.name);
    })
    .catch(() => {});

  const connect = async () => {
    if (stopped || socket) return;
    screen.set(blankScreen());
    problem.set("");
    ended.set(false);
    state.set("Connecting…");
    let ticket: string;
    try {
      ticket = await terminalTicket(props.id);
    } catch (error) {
      if (stopped) return;
      state.set("Closed");
      problem.set(workspaceFailure(error));
      return;
    }
    if (stopped) return;
    const decoder = new TextDecoder();
    let heard = false;
    let exited = false;
    const write = (text: string) => {
      if (!text) return;
      screen.set(feed(screen(), text));
      scroller?.scrollTo?.({ y: 1e7, animated: false });
    };
    let ws: WebSocket;
    try {
      ws = new WebSocket(terminalUrl(props.id, props.program, ticket));
    } catch {
      state.set("Closed");
      problem.set("Could not open the terminal. Try again.");
      return;
    }
    ws.binaryType = "arraybuffer";
    socket = ws;
    ws.onopen = () => {
      if (socket !== ws) return;
      open.set(true);
      state.set("Connected");
    };
    ws.onmessage = (event: { data: unknown }) => {
      if (socket !== ws) return;
      heard = true;
      const data = event.data;
      if (typeof data === "string") {
        const code = exitCode(data);
        if (code !== null) {
          exited = true;
          ended.set(true);
          state.set(code === 0 ? "Finished" : `Ended (code ${code})`);
          if (code === 0 && props.back === "new-workspace") {
            const timer = setTimeout(() => {
              timers.delete(timer);
              if (!stopped) leave();
            }, BACK_AFTER_MS);
            timers.add(timer);
          }
        }
        return;
      }
      if (data instanceof ArrayBuffer) {
        write(decoder.decode(new Uint8Array(data), { stream: true }));
        return;
      }
      // A host that hands binary frames over as a Blob.
      const blob = data as { arrayBuffer?: () => Promise<ArrayBuffer> } | null;
      if (blob && typeof blob.arrayBuffer === "function") {
        void blob.arrayBuffer().then((bytes) => {
          if (socket === ws) write(decoder.decode(new Uint8Array(bytes), { stream: true }));
        });
      }
    };
    ws.onclose = () => {
      if (socket !== ws) return;
      socket = null;
      open.set(false);
      write(decoder.decode());
      if (exited) return;
      state.set("Closed");
      if (!heard) problem.set("The terminal did not open. The workspace must be running with the agent's hosts allowed, and only the person who made it can open it.");
    };
  };
  void connect();

  const sendFrame = (frame: string) => {
    if (!socket || !open()) return false;
    socket.send(frame);
    return true;
  };
  const send = () => {
    const [first, ...later] = inputFrames(draft());
    if (!sendFrame(first)) return;
    draft.set("");
    for (const frame of later) {
      const timer = setTimeout(() => {
        timers.delete(timer);
        sendFrame(frame);
      }, RETURN_AFTER_MS);
      timers.add(timer);
    }
  };
  const links = () => screenLinks(screen()).slice(0, 2);

  return (
    <View testID={`terminal-page-${props.program}`} class="flex-1">
      <PaneHeader
        title={(props.back === "new-workspace" ? SIGNIN_TITLE[props.program] : undefined) ?? TITLE[props.program]}
        subtitle={name() || "Workspace terminal"}
        onBack={leave}
        status={
          <>
            <Text class="text-meta text-muted-foreground">·</Text>
            <Text testID="terminal-state" class={open() ? "text-meta text-working" : "text-meta text-muted-foreground"}>
              {state()}
            </Text>
          </>
        }
        actions={
          <>
            <If when={open()}>
              <Button testID="terminal-close" size="sm" label="Close" onPress={() => socket?.close()} />
            </If>
            <If when={!open() && state() !== "Connecting…"}>
              <Button testID="terminal-reopen" size="sm" label="Open again" onPress={() => void connect()} />
            </If>
            <If when={ended() && props.back === "new-workspace"}>
              <Button testID="terminal-back" variant="primary" size="sm" label="Back to New workspace" onPress={leave} />
            </If>
          </>
        }
      />
      <Scroll testID="terminal-output" class="flex-1" ref={(r: unknown) => (scroller = r as typeof scroller)}>
        <View class="w-full max-w-[808px] gap-3 self-center p-4 wide:px-6">
          <Note>{HELP[props.program]}</Note>
          <If when={problem()}>
            <Text testID="terminal-problem" class="text-body text-destructive">
              {problem()}
            </Text>
          </If>
          <View testID="terminal-lines">
            <Each of={screen().lines}>{(line) => <Line text={line()} />}</Each>
          </View>
        </View>
      </Scroll>

      <View
        testID="terminal-bar"
        class="gap-2 border-t border-border bg-background px-4 pt-2 wide:px-6"
        style={{ paddingBottom: 12 + (isWide() ? 0 : safeArea().bottom) }}
      >
        <View class="w-full max-w-[760px] gap-2 self-center">
          <If when={links().length > 0}>
            <ButtonRow>
              <Each of={links()}>
                {(url) => <Button testID="terminal-link" variant="primary" size="sm" label={`Open ${shortUrl(url(), 32)}`} onPress={() => void openUrl(url()).catch(() => {})} />}
              </Each>
            </ButtonRow>
          </If>
          <View class="flex-row items-center gap-2 rounded-lg border border-border bg-raised pl-3 pr-1 focus-within:border-border-strong">
            <Text class="font-mono text-row text-muted-foreground max-wide:text-input">❯</Text>
            <Input
              testID="terminal-input"
              value={draft()}
              onChange={(e) => draft.set(e.value)}
              onSubmit={send}
              placeholder="Paste the code here"
              accessibilityLabel="Terminal input"
              autoCapitalize="none"
              class="h-9 flex-1 font-mono text-row text-foreground placeholder:text-muted-foreground max-wide:h-11 max-wide:text-input"
            />
            <Button testID="terminal-send" variant="primary" size="sm" label="Send" disabled={!open()} onPress={send} />
          </View>
          <ButtonRow>
            <Each of={KEYS}>
              {(k) => (
                <Button
                  testID={`terminal-key-${k().id}`}
                  variant="ghost"
                  size="sm"
                  label={k().label}
                  accessibilityLabel={k().name}
                  disabled={!open()}
                  onPress={() => void sendFrame(keyFrame(k().keys))}
                />
              )}
            </Each>
            <If when={platform.desktop}>
              <Text class="text-meta text-muted-foreground">Return sends the line</Text>
            </If>
          </ButtonRow>
        </View>
      </View>
    </View>
  );
}
