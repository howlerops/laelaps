// In-memory SandboxPort. Selected by DEV_FAKE_SANDBOX=1; the only sandbox usable under
// `wrangler dev --enable-containers=false` and in vitest.

import type { Outbound } from "./outbound";
import {
  SandboxPortError,
  type PortExecResult,
  type PortSnapshot,
  type SandboxPort,
  type StartOpts,
} from "./port";
import type { PortTerminal, TerminalOpts } from "./terminal";
import { CODEX_AUTH_FILE, type BackupHandle, type InstanceType, type StartMode, WAKE_OWNERS_SCRIPT } from "./types";

export type FakeOp =
  | "start"
  | "startFromSnapshot"
  | "stop"
  | "snapshot"
  | "backup"
  | "restoreBackup"
  | "deleteBackup"
  | "exec"
  | "terminal"
  | "fetchPort";

export class FakeSandbox implements SandboxPort {
  running = false;
  image: string | null = null;
  instance: InstanceType | null = null;
  mode: StartMode | null = null;
  /** The env of the last start (tests check what the hub passed). */
  env: Record<string, string> | undefined = undefined;
  /** The outbound handler's allowlist and rules of the last start (the real port's intercept props). */
  outbound: Outbound | undefined = undefined;
  readonly snapshots = new Map<string, PortSnapshot>();
  /** The backups' "bucket": this fake's own, or one shared between fakes as R2 is between DOs. */
  readonly backups: Map<string, BackupHandle>;
  readonly calls: string[] = [];
  /** Files `test -s` finds (M4-008c). */
  readonly files = new Set<string>();
  /** The `sh -c` scripts run, in order, and the exit code the next one gets (default 0). */
  readonly scripts: string[] = [];
  shExit = 0;
  /** Where each backup was restored to, by backup id. */
  readonly restoredTo = new Map<string, string>();
  /** The `sm openai-borrow` calls (M4-009b): their arguments after `openai-borrow`, and env. */
  readonly borrowCalls: { args: string[]; env: Record<string, string> | undefined }[] = [];
  /** Exit codes for `sm openai-borrow <verb>` (once each); otherwise see `exec`. */
  readonly borrowExit = new Map<string, number>();
  /** The real refresh token `sm openai-borrow token` prints (a fake; `store` rotates it). */
  refreshToken = "rt_fake_real_refresh_token_0";
  /** The `sm setup-copy` calls (M4-008d): their arguments after `setup-copy`. */
  readonly setupCalls: string[][] = [];
  /** The exit code of the next `sm setup-copy` (then 0 again); 127 is an image without it. */
  setupExit = 0;
  /** What `sm setup-copy import` prints. */
  setupOutput = '{"files":3,"skipped":1}\n';

  constructor(bucket?: Map<string, BackupHandle>) {
    this.backups = bucket ?? new Map();
  }
  private seq = 0;
  private static backupIds = 0;
  private failures = new Map<FakeOp, string>();

  /** Make the next call of `op` throw a sandbox_error with `message`. */
  failNext(op: FakeOp, message = `injected ${op} failure`): void {
    this.failures.set(op, message);
  }

  private enter(op: FakeOp): void {
    this.calls.push(op);
    const msg = this.failures.get(op);
    if (msg !== undefined) {
      this.failures.delete(op);
      throw new SandboxPortError("sandbox_error", msg);
    }
  }

  async start(opts: StartOpts): Promise<void> {
    this.enter("start");
    this.running = true;
    this.timeout = null;
    this.image = opts.image;
    this.instance = opts.instance;
    this.mode = opts.mode;
    this.env = opts.env;
    this.outbound = opts.outbound;
  }

  async startFromSnapshot(opts: Omit<StartOpts, "image"> & { id: string }): Promise<void> {
    this.enter("startFromSnapshot");
    if (!this.snapshots.has(opts.id)) {
      throw new SandboxPortError("not_found", `unknown snapshot ${opts.id}`);
    }
    this.running = true;
    this.timeout = null;
    this.instance = opts.instance;
    this.mode = opts.mode;
    this.env = opts.env;
    this.outbound = opts.outbound;
  }

  /** The inactivity timeouts set, in order (Dec 29); a stop or a new start clears it. */
  readonly keptFor: number[] = [];
  /** The timeout the container now has, as Cloudflare would keep it: null after a start or stop. */
  timeout: number | null = null;

  async keepAlive(ms: number): Promise<void> {
    if (!this.running) return;
    this.keptFor.push(ms);
    this.timeout = ms;
  }

  /** What Cloudflare does without an inactivity timeout: the container goes, with no sleep. */
  vanish(): void {
    this.running = false;
    this.timeout = null;
  }

  async stop(): Promise<void> {
    this.enter("stop");
    this.timeout = null;
    this.running = false;
    this.outbound = undefined;
  }

  async snapshot(name?: string): Promise<PortSnapshot> {
    this.enter("snapshot");
    const snap: PortSnapshot = { id: `snap-${++this.seq}`, size: 1024, ...(name ? { name } : {}) };
    this.snapshots.set(snap.id, snap);
    return snap;
  }

  async backup(dir: string, name?: string): Promise<BackupHandle> {
    this.enter("backup");
    const handle: BackupHandle = {
      // One count for every fake, so fakes sharing a bucket never reuse an id (as R2 keys don't).
      id: `bak-${++FakeSandbox.backupIds}`,
      dir,
      size: 2048,
      sha256: "0".repeat(64),
      format: "tar+zstd/1",
      ...(name ? { name } : {}),
    };
    this.backups.set(handle.id, handle);
    return handle;
  }

  async restoreBackup(handle: BackupHandle, dir?: string): Promise<void> {
    this.enter("restoreBackup");
    if (!this.backups.has(handle.id)) {
      throw new SandboxPortError("not_found", `unknown backup ${handle.id}`);
    }
    this.restoredTo.set(handle.id, dir ?? handle.dir);
  }

  async deleteBackup(handle: BackupHandle): Promise<void> {
    this.enter("deleteBackup");
    this.backups.delete(handle.id);
  }

  /**
   * `echo` prints its args, `false` exits 1, `touch` and `rm` succeed, `env` prints KEY=VALUE
   * lines, `test -s <path>` finds `files`, `sh -c <script>` records the script and exits
   * `shExit` (then 0 again); `sm openai-borrow check|token` succeed while `files` has
   * CODEX_AUTH_FILE (`token` prints `refreshToken`), `store` takes `SM_OPENAI_REFRESH`'s refresh
   * token as the new `refreshToken`, any verb's exit code can be set in `borrowExit`;
   * `sm setup-copy` exits `setupExit` and its imports print `setupOutput`; anything else exits 127.
   */
  async exec(
    cmd: string[],
    opts: { env?: Record<string, string>; cwd?: string },
  ): Promise<PortExecResult> {
    this.enter("exec");
    const [bin, ...args] = cmd;
    switch (bin) {
      case "echo":
        return { exitCode: 0, stdout: `${args.join(" ")}\n`, stderr: "" };
      case "false":
        return { exitCode: 1, stdout: "", stderr: "" };
      case "touch":
      case "rm":
      case "mkdir":
        return { exitCode: 0, stdout: "", stderr: "" };
      case "test":
        return { exitCode: this.files.has(args.at(-1) ?? "") ? 0 : 1, stdout: "", stderr: "" };
      case "sh": {
        const script = args.at(-1) ?? "";
        this.scripts.push(script);
        const exitCode = this.shExit;
        this.shExit = 0;
        // The wake's owner check prints how many entries it gave back (none here).
        return { exitCode, stdout: script === WAKE_OWNERS_SCRIPT ? "0\n" : "", stderr: "" };
      }
      case "sm": {
        if (args[0] === "setup-copy") {
          this.setupCalls.push(args.slice(1));
          const exitCode = this.setupExit;
          this.setupExit = 0;
          const prints = exitCode === 0 && args[1] !== "export";
          return { exitCode, stdout: prints ? this.setupOutput : "", stderr: "" };
        }
        if (args[0] !== "openai-borrow") return { exitCode: 127, stdout: "", stderr: "" };
        const verb = args[1] ?? "";
        this.borrowCalls.push({ args: args.slice(1), env: opts.env });
        const set = this.borrowExit.get(verb);
        this.borrowExit.delete(verb);
        const signedIn = this.files.has(CODEX_AUTH_FILE);
        const exitCode = set ?? ((verb === "check" || verb === "token") && !signedIn ? 3 : 0);
        if (exitCode !== 0) return { exitCode, stdout: "", stderr: "" };
        if (verb === "token") return { exitCode, stdout: this.refreshToken, stderr: "" };
        if (verb === "store") {
          const answer = JSON.parse(opts.env?.["SM_OPENAI_REFRESH"] ?? "{}") as { refresh_token?: unknown };
          if (typeof answer.refresh_token === "string") this.refreshToken = answer.refresh_token;
        }
        return { exitCode, stdout: "", stderr: "" };
      }
      case "env":
        return {
          exitCode: 0,
          stdout: Object.entries(opts.env ?? {})
            .map(([k, v]) => `${k}=${v}\n`)
            .join(""),
          stderr: "",
        };
      default:
        return { exitCode: 127, stdout: "", stderr: `${bin}: command not found\n` };
    }
  }

  /** The last terminal started: its argv and options (tests check the user, cwd and env). */
  lastTerminal: { cmd: string[]; opts: TerminalOpts; sizes: [number, number][]; killed: boolean; end(code: number): void } | null =
    null;

  /**
   * A fake terminal: it prints `$ <argv>` and then echoes every keystroke back; `end(code)` (on
   * `lastTerminal`) ends it as the program would, and a kill ends it with 130.
   */
  async terminal(cmd: string[], opts: TerminalOpts): Promise<PortTerminal> {
    this.enter("terminal");
    if (!this.running) throw new SandboxPortError("invalid_state", "workspace is stopped");
    let ctl!: ReadableStreamDefaultController<Uint8Array>;
    let finish!: (code: number) => void;
    const exited = new Promise<number>((resolve) => (finish = resolve));
    const output = new ReadableStream<Uint8Array>({
      start(c) {
        ctl = c;
      },
    });
    const enc = new TextEncoder();
    ctl.enqueue(enc.encode(`$ ${cmd.join(" ")}\r\n`));
    let done = false;
    const state = {
      cmd,
      opts,
      sizes: [] as [number, number][],
      killed: false,
      end: (code: number) => {
        if (done) return;
        done = true;
        ctl.close();
        finish(code);
      },
    };
    this.lastTerminal = state;
    return {
      write: async (bytes) => {
        if (!done) ctl.enqueue(bytes.slice());
      },
      output,
      exited,
      resize: (cols, rows) => {
        state.sizes.push([cols, rows]);
      },
      kill: () => {
        state.killed = true;
        state.end(130);
      },
    };
  }

  async fetchPort(port: number, request: Request): Promise<Response> {
    this.enter("fetchPort");
    return new Response(`fake preview port=${port} path=${new URL(request.url).pathname}`);
  }
}
