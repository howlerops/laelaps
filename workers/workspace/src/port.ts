// The narrow seam between the Workspace DO and the sandbox. The DO only ever talks to a
// SandboxPort: `CloudflareSandbox` (src/sandbox.ts) drives the real Container + @cloudflare/sandbox,
// `FakeSandbox` (src/fake.ts) is an in-memory stand-in for tests and `wrangler dev`.

import type { Outbound } from "./outbound";
import type { PortTerminal, TerminalOpts } from "./terminal";
import type { BackupHandle, InstanceType, StartMode } from "./types";

export type PortErrorCode = "not_found" | "sandbox_error" | "invalid_state" | "invalid_argument";

export class SandboxPortError extends Error {
  readonly code: PortErrorCode;
  constructor(code: PortErrorCode, message: string) {
    super(message);
    this.name = "SandboxPortError";
    this.code = code;
  }
}

export interface PortExecResult {
  exitCode: number;
  stdout: string;
  stderr: string;
}

export interface PortSnapshot {
  id: string;
  size: number;
  name?: string;
}

export interface StartOpts {
  image: string;
  instance: InstanceType;
  mode: StartMode;
  env?: Record<string, string>;
  outbound?: Outbound;
}

export interface SandboxPort {
  /** True while the container is up (the container can also exit on its own). */
  readonly running: boolean;
  /**
   * `env` goes to the main process only; the port never keeps it. With `outbound` the
   * container's HTTP and HTTPS go through the outbound handler (allowlist and credentials,
   * M4-004); without it only hub.internal resolves. Neither is kept past the container.
   */
  start(opts: StartOpts): Promise<void>;
  /** Replace whatever is running with a container restored from a snapshot. */
  startFromSnapshot(opts: Omit<StartOpts, "image"> & { id: string }): Promise<void>;
  stop(): Promise<void>;
  /**
   * How long the running container may outlive a quiet Durable Object (Dec 29). Lost when the DO
   * restarts, so it is set again on every start, wake, restore, activity and alarm. No-op when
   * nothing runs.
   */
  keepAlive(ms: number): Promise<void>;
  snapshot(name?: string): Promise<PortSnapshot>;
  backup(dir: string, name?: string): Promise<BackupHandle>;
  restoreBackup(handle: BackupHandle, dir?: string): Promise<void>;
  /** Deletes the backup's object. Needs no running container; an object already gone is fine. */
  deleteBackup(handle: BackupHandle): Promise<void>;
  exec(
    cmd: string[],
    opts: { env?: Record<string, string>; cwd?: string },
  ): Promise<PortExecResult>;
  /**
   * Starts `cmd` in a pseudo-terminal as `opts.user` (M4-008b, the workspace terminal). The
   * caller owns the process: it writes the keystrokes, reads the output and kills it.
   */
  terminal(cmd: string[], opts: TerminalOpts): Promise<PortTerminal>;
  /** Forward a request to a TCP port inside the sandbox (previews). */
  fetchPort(port: number, request: Request): Promise<Response>;
}
