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
import type { BackupHandle, InstanceType, StartMode } from "./types";

export type FakeOp =
  | "start"
  | "startFromSnapshot"
  | "stop"
  | "snapshot"
  | "backup"
  | "restoreBackup"
  | "deleteBackup"
  | "exec"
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
  readonly backups = new Map<string, BackupHandle>();
  readonly calls: string[] = [];
  private seq = 0;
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
    this.instance = opts.instance;
    this.mode = opts.mode;
    this.env = opts.env;
    this.outbound = opts.outbound;
  }

  async stop(): Promise<void> {
    this.enter("stop");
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
      id: `bak-${++this.seq}`,
      dir,
      size: 2048,
      sha256: "0".repeat(64),
      format: "tar+zstd/1",
      ...(name ? { name } : {}),
    };
    this.backups.set(handle.id, handle);
    return handle;
  }

  async restoreBackup(handle: BackupHandle, _dir?: string): Promise<void> {
    this.enter("restoreBackup");
    if (!this.backups.has(handle.id)) {
      throw new SandboxPortError("not_found", `unknown backup ${handle.id}`);
    }
  }

  async deleteBackup(handle: BackupHandle): Promise<void> {
    this.enter("deleteBackup");
    this.backups.delete(handle.id);
  }

  /** `echo` prints its args, `false` exits 1, `touch` succeeds, `env` prints KEY=VALUE lines; anything else exits 127. */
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
        return { exitCode: 0, stdout: "", stderr: "" };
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

  async fetchPort(port: number, request: Request): Promise<Response> {
    this.enter("fetchPort");
    return new Response(`fake preview port=${port} path=${new URL(request.url).pathname}`);
  }
}
