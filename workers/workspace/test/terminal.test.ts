// M4-008b: the workspace terminal, where a person signs in to Claude Code with their own Claude
// account. Fixed programs only, run as `harness` in /workspace with Claude Code's config dir in
// the sleep backup; the bytes are relayed, never kept.

import { env, runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import type { FakeSandbox } from "../src/fake";
import type { Env, WorkspaceDO } from "../src/index";
import {
  KEEP_AWAKE_EVERY_MS,
  MAX_INPUT_BYTES,
  TERMINAL_PROGRAMS,
  parseTerminal,
  pumpTerminal,
  terminalEnv,
  type PortTerminal,
  type TerminalSocket,
} from "../src/terminal";
import { CA_CERT_PATH, HARNESS_CLAUDE_DIR, HARNESS_TOKEN_FILE, type Result } from "../src/types";

declare module "cloudflare:test" {
  // eslint-disable-next-line @typescript-eslint/no-empty-object-type
  interface ProvidedEnv extends Env {}
}

function ok<T>(r: Result<T>): T {
  if (!r.ok) throw new Error(`expected ok, got ${r.error.code}: ${r.error.message}`);
  return r.value;
}

const IMG = "registry.cloudflare.com/acct/workspace:1";
let n = 0;

describe("parseTerminal", () => {
  it("defaults to Claude Code's own login at 80x24", () => {
    expect(parseTerminal(new URLSearchParams())).toEqual({
      program: "login",
      argv: ["claude", "auth", "login"],
      cols: 80,
      rows: 24,
    });
  });

  it("runs only the fixed Claude Code programs", () => {
    expect(Object.keys(TERMINAL_PROGRAMS).sort()).toEqual([
      "claude",
      "continue",
      "forget-token",
      "login",
      "logout",
      "setup-token",
      "status",
    ]);
    // Claude Code itself, or `sm` starting the unmodified `claude` (claude-exec, claude-setup-token),
    // or the removal of the token file and nothing else.
    for (const [name, argv] of Object.entries(TERMINAL_PROGRAMS)) {
      if (argv[0] === "sm") expect(["claude-exec", "claude-setup-token"]).toContain(argv[1]);
      else if (argv[0] === "rm") expect(argv).toEqual(["rm", "-f", HARNESS_TOKEN_FILE]);
      else expect(argv[0], name).toBe("claude");
    }
    expect(TERMINAL_PROGRAMS["setup-token"]).toEqual(["sm", "claude-setup-token"]);
    expect(parseTerminal(new URLSearchParams("program=continue&cols=120&rows=40"))).toMatchObject({
      argv: ["sm", "claude-exec", "--", "--continue"],
      cols: 120,
      rows: 40,
    });
    for (const bad of ["bash", "sh", "toString", "__proto__", "claude auth login", ""]) {
      expect(typeof parseTerminal(new URLSearchParams({ program: bad }))).toBe("string");
    }
  });

  it("refuses sizes out of range", () => {
    for (const q of ["cols=9", "cols=501", "rows=201", "rows=-1", "cols=1e2", "cols=80.5", "cols="]) {
      expect(typeof parseTerminal(new URLSearchParams(q))).toBe("string");
    }
  });
});

describe("terminalEnv", () => {
  it("keeps Claude Code's state in the harness user's config dir, pinned and quiet", () => {
    const e = terminalEnv(false);
    expect(e).toMatchObject({
      HOME: "/home/harness",
      USER: "harness",
      CLAUDE_CONFIG_DIR: HARNESS_CLAUDE_DIR,
      DISABLE_AUTOUPDATER: "1",
      DISABLE_UPDATES: "1",
      CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
    });
    // No credential of any kind and nothing of the runner's: Claude Code signs in by itself.
    for (const key of Object.keys(e)) {
      expect(key).not.toMatch(/^(ANTHROPIC_|CLAUDE_CODE_OAUTH|SM_)/);
      expect(key).not.toMatch(/KEY|TOKEN|SECRET|CREDENTIAL/);
    }
    expect(e["NODE_EXTRA_CA_CERTS"]).toBeUndefined();
    expect(terminalEnv(true)["NODE_EXTRA_CA_CERTS"]).toBe(CA_CERT_PATH);
  });
});

/** A fake socket: records what the server sent and lets the test send client frames. */
function socket() {
  const sent: (string | Uint8Array)[] = [];
  const listeners: Record<string, ((e: { data: unknown }) => void)[]> = {};
  let closed: number | null = null;
  const s: TerminalSocket = {
    send: (d) => sent.push(typeof d === "string" ? d : new Uint8Array(d instanceof ArrayBuffer ? d : d.buffer)),
    close: (code) => {
      closed = code ?? 1000;
    },
    addEventListener: (type: string, l: (e: { data: unknown }) => void) => {
      (listeners[type] ??= []).push(l);
    },
  } as TerminalSocket;
  return {
    s,
    sent,
    closed: () => closed,
    emit: (type: string, data?: unknown) => {
      for (const l of listeners[type] ?? []) l({ data });
    },
  };
}

function fakeTerm() {
  const written: Uint8Array[] = [];
  const sizes: [number, number][] = [];
  let ctl!: ReadableStreamDefaultController<Uint8Array>;
  let finish!: (code: number) => void;
  let killed = false;
  const t: PortTerminal = {
    write: async (b) => {
      written.push(b.slice());
    },
    output: new ReadableStream({ start: (c) => void (ctl = c) }),
    exited: new Promise((r) => (finish = r)),
    resize: (c, r) => void sizes.push([c, r]),
    kill: () => {
      killed = true;
    },
  };
  return { t, written, sizes, out: (b: Uint8Array) => ctl.enqueue(b), end: (code: number) => (ctl.close(), finish(code)), killed: () => killed };
}

const text = (b: Uint8Array | string | undefined) => (typeof b === "string" ? b : new TextDecoder().decode(b));

describe("pumpTerminal", () => {
  it("relays keystrokes and output, resizes, ends with the exit code", async () => {
    const term = fakeTerm();
    const sock = socket();
    let clock = 0;
    let awake = 0;
    const done = pumpTerminal(term.t, sock.s, async () => void awake++, () => clock);
    sock.emit("message", new TextEncoder().encode("abc").buffer);
    sock.emit("message", JSON.stringify({ t: "in", data: "code-from-browser\r" }));
    sock.emit("message", JSON.stringify({ t: "resize", cols: 100, rows: 30 }));
    sock.emit("message", JSON.stringify({ t: "resize", cols: 5, rows: 30 }));
    sock.emit("message", "not json");
    sock.emit("message", new Uint8Array(MAX_INPUT_BYTES + 1).buffer);
    expect(term.written.map(text)).toEqual(["abc", "code-from-browser\r"]);
    expect(term.sizes).toEqual([[100, 30]]);
    expect(awake).toBe(0);
    clock += KEEP_AWAKE_EVERY_MS;
    term.out(new TextEncoder().encode("Login successful"));
    term.end(0);
    await done;
    expect(awake).toBe(1);
    expect(text(sock.sent[0])).toBe("Login successful");
    expect(JSON.parse(text(sock.sent.at(-1)))).toEqual({ t: "exit", code: 0 });
    expect(sock.closed()).toBe(1000);
    expect(term.killed()).toBe(false);
  });

  it("kills the program when the client goes away", async () => {
    const term = fakeTerm();
    const sock = socket();
    const done = pumpTerminal(term.t, sock.s, async () => undefined);
    sock.emit("close");
    expect(term.killed()).toBe(true);
    term.end(130);
    await done;
    expect(sock.sent).toEqual([]);
  });
});

describe("the DO's /terminal", () => {
  async function opened(query: string) {
    const stub = env.WORKSPACE.getByName(`term-${++n}`);
    ok(await stub.start({ image: IMG, egress: ["api.anthropic.com", "claude.ai", "platform.claude.com"] }));
    const res = await stub.fetch(`https://workspace.internal/terminal?${query}`, { headers: { upgrade: "websocket" } });
    return { stub, res };
  }

  it("refuses a stopped workspace, a plain GET and an unknown program", async () => {
    const stub = env.WORKSPACE.getByName(`term-${++n}`);
    const stopped = await stub.fetch("https://workspace.internal/terminal", { headers: { upgrade: "websocket" } });
    expect(stopped.status).toBe(409);
    ok(await stub.start({ image: IMG }));
    expect((await stub.fetch("https://workspace.internal/terminal")).status).toBe(400);
    const bash = await stub.fetch("https://workspace.internal/terminal?program=bash", { headers: { upgrade: "websocket" } });
    expect(bash.status).toBe(400);
  });

  it("runs Claude Code's login as harness in /workspace over a WebSocket", async () => {
    const { stub, res } = await opened("program=login&cols=100&rows=30");
    expect(res.status).toBe(101);
    const ws = res.webSocket;
    if (!ws) throw new Error("no websocket");
    const got: string[] = [];
    let echoed!: () => void;
    const echo = new Promise<void>((r) => (echoed = r));
    ws.addEventListener("message", (e) => {
      got.push(typeof e.data === "string" ? e.data : new TextDecoder().decode(e.data as ArrayBuffer));
      if (got.join("").includes("pasted-code")) echoed();
    });
    ws.accept();
    ws.send(JSON.stringify({ t: "in", data: "pasted-code\r" }));
    await echo;
    expect(got.join("")).toContain("$ claude auth login");
    await runInDurableObject(stub, async (inst: WorkspaceDO, state: DurableObjectState) => {
      const port = inst.port as FakeSandbox;
      const t = port.lastTerminal;
      expect(t?.cmd).toEqual(["claude", "auth", "login"]);
      expect(t?.opts).toMatchObject({ user: "harness", cwd: "/workspace", cols: 100, rows: 30 });
      expect(t?.opts.env["CLAUDE_CONFIG_DIR"]).toBe(HARNESS_CLAUDE_DIR);
      expect(t?.opts.env["NODE_EXTRA_CA_CERTS"]).toBe(CA_CERT_PATH);
      // Nothing of the session reaches the DO's storage.
      const stored = JSON.stringify([...(await state.storage.list()).entries()]);
      expect(stored).not.toContain("pasted-code");
    });
    ws.close(1000, "done");
  });
});
