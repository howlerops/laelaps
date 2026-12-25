// The workspace terminal (M4-008b, docs/ops/harness-login.md): a WebSocket on the Workspace DO
// (`GET /terminal?program=...&cols=&rows=`) that runs one of a few fixed programs as the
// `harness` user in a pseudo-terminal, so a person can sign in to Claude Code with their own
// Claude account inside their cloud workspace, the way they would on a Sprite.
//
// What crosses it is terminal bytes and nothing else: Claude Code's login prints a URL, the
// person opens it on their phone, signs in on Anthropic's own pages and, if the browser shows a
// code, pastes it back here. Claude Code itself exchanges that code for its token, straight with
// Anthropic (through the outbound handler, which has no rule on Anthropic's hosts for a keyless
// workspace and passes the request's own headers through), and keeps the token in its own config
// directory (HARNESS_CLAUDE_DIR). This module never parses, logs or keeps any of the bytes.
//
// Since M4-009a the same terminal also runs the other agents' own ChatGPT sign-ins (Codex, omp,
// Teumi: AGENT_PROGRAMS), in the same way.
//
// Frames: binary frames from the client are keystrokes; a text frame is JSON control,
// `{"t":"in","data":"<text>"}` (keystrokes as text, for clients that only send strings) or
// `{"t":"resize","cols":N,"rows":N}`. The server sends the terminal's output as binary frames,
// then `{"t":"exit","code":N}` as text, then closes.

import { CA_ENV, HARNESS_CLAUDE_DIR, HARNESS_CODEX_HOME, HARNESS_PATH, HARNESS_TOKEN_FILE, HARNESS_TOOLS_ENV } from "./types";

/** The Linux user every terminal program runs as: the user whose home holds Claude Code's login. */
export const TERMINAL_USER = "harness";
/** Where the programs start: the workspace's repos. */
export const TERMINAL_CWD = "/workspace";

/**
 * The programs a terminal may run, by name. Fixed argv, nothing from the client: the terminal
 * is for Claude Code's own sign-in and sessions, not a general shell.
 *
 * - `login`: `claude auth login`, Claude Code's own browser sign-in (the default);
 * - `setup-token` (M4-008c): `claude setup-token` through `sm claude-setup-token`, which runs it in
 *   a terminal of its own inside the sandbox, passes the sign-in URL and the pasted code, keeps
 *   the token it prints out of this terminal and saves it to HARNESS_TOKEN_FILE (0600). Tasks
 *   (the runner's `claude-code` harness) and new workspaces made with `login_from` use that file;
 * - `status`: `claude auth status --text` with the token file's token if there is one (through
 *   `sm claude-exec`), so it shows the sign-in tasks use and until when;
 * - `claude`: an interactive Claude Code session in /workspace, on the same sign-in;
 * - `continue`: `claude --continue`, the last session again (its history is in the config
 *   directory, which survives sleep and wake);
 * - `logout`: `claude auth logout` (the interactive sign-in);
 * - `forget-token`: deletes the token file (the token itself stays valid until it expires).
 *
 * `sm claude-exec` starts the unmodified `claude` with the given arguments; it changes only the
 * environment (the token, CLAUDE_CONFIG_DIR).
 */
export const TERMINAL_PROGRAMS: Readonly<Record<string, readonly string[]>> = {
  login: ["claude", "auth", "login"],
  "setup-token": ["sm", "claude-setup-token"],
  status: ["sm", "claude-exec", "--", "auth", "status", "--text"],
  claude: ["sm", "claude-exec"],
  continue: ["sm", "claude-exec", "--", "--continue"],
  logout: ["claude", "auth", "logout"],
  "forget-token": ["rm", "-f", HARNESS_TOKEN_FILE],
};

/**
 * The other agents' sign-in programs (M4-009a, docs/ops/agents-in-workspaces.md), each with a
 * ChatGPT account, each the agent's own device-code flow: it prints a URL and a one-time code, the
 * person opens the URL on their phone, signs in on OpenAI's pages and enters the code there, and
 * the agent, polling from inside the sandbox, saves its own sign-in under the harness user's home
 * (HARNESS_AGENT_DIRS, in the sleep backup). Fixed argv, as above.
 *
 * - `codex-login`: `codex login --device-auth` (the official Codex CLI's sign-in for a machine
 *   without a browser), into CODEX_HOME;
 * - `codex-status`: `codex login status`;
 * - `omp-login`: `omp login openai-codex-device`, omp's headless (device-code) ChatGPT sign-in,
 *   stored as its `openai-codex` provider; omp's plain `openai-codex` waits for a browser
 *   redirect to localhost, which a phone cannot reach;
 * - `teumi-login`: `teumi auth login --provider chatgpt` (without `--provider` Teumi signs in to a
 *   Claude plan, which runs only through the unmodified Claude Code here);
 * - `teumi-status`: `teumi auth status`, every provider's state with keys masked.
 *
 * No program here signs in to Anthropic or reads Claude Code's config dir, and none is given the
 * Claude token (agentEnv). A workspace that borrows its ChatGPT session from another (M4-009b)
 * refuses the three sign-ins (`BORROWER_REFUSED_PROGRAMS` in core.ts): sign in on the source.
 */
export const AGENT_PROGRAMS: Readonly<Record<string, readonly string[]>> = {
  "codex-login": ["codex", "login", "--device-auth"],
  "codex-status": ["codex", "login", "status"],
  "omp-login": ["omp", "login", "openai-codex-device"],
  "teumi-login": ["teumi", "auth", "login", "--provider", "chatgpt"],
  "teumi-status": ["teumi", "auth", "status"],
};
export const DEFAULT_PROGRAM = "login";

/** The argv of a program by name, Claude Code's or another agent's; none for anything else. */
function programArgv(program: string): readonly string[] | undefined {
  if (Object.hasOwn(TERMINAL_PROGRAMS, program)) return TERMINAL_PROGRAMS[program];
  if (Object.hasOwn(AGENT_PROGRAMS, program)) return AGENT_PROGRAMS[program];
  return undefined;
}

export const MIN_SIZE = 10;
export const MAX_COLS = 500;
export const MAX_ROWS = 200;
/** Most bytes one client frame may carry. */
export const MAX_INPUT_BYTES = 64 * 1024;
/** How often an open terminal keeps the workspace awake (it sees no hub traffic). */
export const KEEP_AWAKE_EVERY_MS = 30_000;

export interface TerminalSpec {
  program: string;
  argv: string[];
  cols: number;
  rows: number;
}

/** Reads `program`, `cols` and `rows`; an error message for anything else. */
export function parseTerminal(params: URLSearchParams): TerminalSpec | string {
  const program = params.get("program") ?? DEFAULT_PROGRAM;
  const argv = programArgv(program);
  if (!argv) return `program must be one of ${[...Object.keys(TERMINAL_PROGRAMS), ...Object.keys(AGENT_PROGRAMS)].join(", ")}`;
  const size = (name: string, fallback: number, max: number): number | string => {
    const raw = params.get(name);
    if (raw === null) return fallback;
    const n = /^\d{1,4}$/.test(raw) ? Number(raw) : NaN;
    return Number.isInteger(n) && n >= MIN_SIZE && n <= max ? n : `${name} must be ${MIN_SIZE} to ${max}`;
  };
  const cols = size("cols", 80, MAX_COLS);
  if (typeof cols === "string") return cols;
  const rows = size("rows", 24, MAX_ROWS);
  if (typeof rows === "string") return rows;
  return { program, argv: [...argv], cols, rows };
}

/** What every terminal program gets: the harness user's home and a plain terminal. */
function baseEnv(outbound: boolean): Record<string, string> {
  return {
    HOME: "/home/harness",
    USER: TERMINAL_USER,
    LOGNAME: TERMINAL_USER,
    SHELL: "/bin/bash",
    TERM: "xterm-256color",
    LANG: "C.UTF-8",
    PATH: HARNESS_PATH,
    RUSTUP_HOME: "/opt/rustup",
    ...HARNESS_TOOLS_ENV,
    ...(outbound ? CA_ENV : {}),
  };
}

/**
 * The environment of a terminal program (exec() inherits only PATH from the container). Claude
 * Code keeps everything, its login included, in HARNESS_CLAUDE_DIR; it does not update itself
 * (the image pins its version) and sends no optional telemetry. With the outbound handler on,
 * the usual CA variables point at the runtime's CA, as the runner's start env does. Another
 * agent's program (AGENT_PROGRAMS) gets agentEnv instead.
 */
export function terminalEnv(outbound: boolean, program: string = DEFAULT_PROGRAM): Record<string, string> {
  if (Object.hasOwn(AGENT_PROGRAMS, program)) return agentEnv(outbound);
  return {
    ...baseEnv(outbound),
    CLAUDE_CONFIG_DIR: HARNESS_CLAUDE_DIR,
    DISABLE_AUTOUPDATER: "1",
    DISABLE_UPDATES: "1",
    CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
  };
}

/**
 * The environment of another agent's sign-in program (M4-009a): Codex's home named outright,
 * omp's and Teumi's state under HOME by default. Nothing of Claude Code: no CLAUDE_CONFIG_DIR, no
 * CLAUDE_CODE_OAUTH_TOKEN, no token file. (`sm claude-exec` puts the token into `claude`'s own
 * environment only; this terminal never holds it.)
 */
export function agentEnv(outbound: boolean): Record<string, string> {
  return { ...baseEnv(outbound), CODEX_HOME: HARNESS_CODEX_HOME };
}

/** A program running in a pseudo-terminal in the sandbox (SandboxPort.terminal). */
export interface PortTerminal {
  write(bytes: Uint8Array): Promise<void>;
  readonly output: ReadableStream<Uint8Array>;
  readonly exited: Promise<number>;
  resize(cols: number, rows: number): void;
  kill(): void;
}

export interface TerminalOpts {
  env: Record<string, string>;
  cwd: string;
  user: string;
  cols: number;
  rows: number;
}

/** The smallest surface of a server WebSocket the pump needs (tests pass a fake). */
export interface TerminalSocket {
  send(data: ArrayBuffer | ArrayBufferView | string): void;
  close(code?: number, reason?: string): void;
  addEventListener(type: "message", listener: (event: { data: unknown }) => void): void;
  addEventListener(type: "close" | "error", listener: () => void): void;
}

function control(text: string): { t: "in"; data: string } | { t: "resize"; cols: number; rows: number } | null {
  let value: unknown;
  try {
    value = JSON.parse(text);
  } catch {
    return null;
  }
  const o = value as Record<string, unknown> | null;
  if (o?.["t"] === "in" && typeof o["data"] === "string") return { t: "in", data: o["data"] };
  const cols = o?.["cols"];
  const rows = o?.["rows"];
  if (
    o?.["t"] === "resize" &&
    Number.isInteger(cols) &&
    Number.isInteger(rows) &&
    (cols as number) >= MIN_SIZE &&
    (cols as number) <= MAX_COLS &&
    (rows as number) >= MIN_SIZE &&
    (rows as number) <= MAX_ROWS
  ) {
    return { t: "resize", cols: cols as number, rows: rows as number };
  }
  return null;
}

/**
 * Joins a terminal to a WebSocket until either ends: client keystrokes to the program, its
 * output to the client, its exit code last. Closing the socket kills the program. `keepAwake`
 * runs at most every KEEP_AWAKE_EVERY_MS while bytes flow, so an open sign-in is not put to
 * sleep. Nothing that passes is logged or kept.
 */
export function pumpTerminal(
  term: PortTerminal,
  socket: TerminalSocket,
  keepAwake: () => Promise<unknown>,
  now: () => number = Date.now,
): Promise<void> {
  let open = true;
  let lastAwake = now();
  const awake = () => {
    if (now() - lastAwake < KEEP_AWAKE_EVERY_MS) return;
    lastAwake = now();
    keepAwake().catch(() => undefined);
  };
  const end = () => {
    if (!open) return;
    open = false;
    term.kill();
  };
  const enc = new TextEncoder();
  socket.addEventListener("message", (event) => {
    if (!open) return;
    const data = event.data;
    let bytes: Uint8Array | null = null;
    if (typeof data === "string") {
      const c = control(data);
      if (c?.t === "resize") term.resize(c.cols, c.rows);
      else if (c?.t === "in") bytes = enc.encode(c.data);
    } else if (data instanceof ArrayBuffer) {
      bytes = new Uint8Array(data);
    } else if (ArrayBuffer.isView(data)) {
      bytes = new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
    }
    if (bytes && bytes.byteLength > 0 && bytes.byteLength <= MAX_INPUT_BYTES) {
      awake();
      term.write(bytes).catch(() => undefined);
    }
  });
  socket.addEventListener("close", end);
  socket.addEventListener("error", end);
  return (async () => {
    const reader = term.output.getReader();
    try {
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        if (open && value.byteLength > 0) {
          awake();
          socket.send(value);
        }
      }
    } catch {
      // The program's output ended with an error; its exit code still comes below.
    }
    const code = await term.exited.catch(() => -1);
    if (open) {
      open = false;
      socket.send(JSON.stringify({ t: "exit", code }));
      socket.close(1000, "exited");
    }
  })();
}
