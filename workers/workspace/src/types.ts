// Wire types for the Workspace DO (plan §4.3). Every method takes one JSON-serialisable request
// object and returns a `Result`. The same shapes travel over JS RPC and over `POST /rpc/<method>`.

export const INSTANCE_TYPES = [
  "lite",
  "basic",
  "standard-1",
  "standard-2",
  "standard-3",
  "standard-4",
] as const;
export type InstanceType = (typeof INSTANCE_TYPES)[number];

export const RPC_METHODS = [
  "start",
  "stop",
  "status",
  "snapshot",
  "restore",
  "backup",
  "restoreBackup",
  "deleteBackup",
  "exec",
  "preview",
] as const;
export type RpcMethod = (typeof RPC_METHODS)[number];

export type ErrorCode =
  | "invalid_argument" // the request failed validation
  | "invalid_state" // e.g. exec while stopped, start while running
  | "not_found" // unknown snapshot / backup / method
  | "sandbox_error" // the SDK / container failed
  | "internal";

export interface RpcError {
  code: ErrorCode;
  message: string;
}

export type Result<T> = { ok: true; value: T } | { ok: false; error: RpcError };

export type WorkspaceState = "stopped" | "running";

/** Opaque, serialisable record of a DirectoryBackup (the SDK's DirectoryBackupRecord). */
export interface BackupHandle {
  id: string;
  dir: string;
  size: number;
  sha256: string;
  format: string;
  name?: string;
}

/**
 * What the container runs as its main process. `runner` (the default) is the image's CMD,
 * `sm --host sandbox`, which needs the hub URL, machine id and credential in `env` (M1A-016)
 * and exits without them. `idle` keeps the container up with `sleep infinity` and no runner, for the
 * sandbox spikes (M0-009/M0-010) that measure the container itself.
 */
export const START_MODES = ["runner", "idle"] as const;
export type StartMode = (typeof START_MODES)[number];
export const IDLE_ENTRYPOINT: readonly string[] = ["sleep", "infinity"];

/**
 * The hostname the runner in the sandbox dials for the hub (`SM_HUB_URL=http://hub.internal`,
 * M1A-016). Egress is off, so only names the Workspace DO intercepts resolve; this one goes to the
 * `HUB` service binding. The hop is plain HTTP from the container to the Workers runtime on the
 * same machine; the service binding carries it on to the hub.
 */
export const HUB_INTERNAL_HOST = "hub.internal";
export const HUB_INTERNAL_URL = `http://${HUB_INTERNAL_HOST}`;

export interface StartRequest {
  /** Pinned workspace image reference. */
  image: string;
  instance?: InstanceType;
  mode?: StartMode;
  /**
   * Environment for the container's main process, e.g. SM_HUB_URL, SM_MACHINE_ID and the
   * short-lived SM_MACHINE_CREDENTIAL the hub mints per start. Passed to the container only:
   * never stored, logged or returned.
   */
  env?: Record<string, string>;
}
export interface StartResponse {
  state: "running";
  image: string;
  instance: InstanceType;
}

export type StopRequest = Record<string, never>;
export interface StopResponse {
  state: "stopped";
  /** False when the workspace was already stopped. */
  wasRunning: boolean;
}

export type StatusRequest = Record<string, never>;
export interface StatusResponse {
  state: WorkspaceState;
  image: string | null;
  instance: InstanceType | null;
  startedAt: number | null;
  lastSnapshotId: string | null;
}

export interface SnapshotRequest {
  name?: string;
}
export interface SnapshotResponse {
  id: string;
  size: number;
  name?: string;
}

export interface RestoreRequest {
  /** Snapshot id from `snapshot()`. Restarts the container from it. */
  id: string;
  /** Main process after the restart, as for start (default `runner`). */
  mode?: StartMode;
  /** As for start: the main process's environment, never stored. */
  env?: Record<string, string>;
}
export interface RestoreResponse {
  state: "running";
  restoredFrom: string;
}

export interface BackupRequest {
  /** Absolute directory inside the sandbox, e.g. /workspace. */
  dir: string;
  name?: string;
}
export interface BackupResponse {
  handle: BackupHandle;
}

export interface RestoreBackupRequest {
  handle: BackupHandle;
  /** Restore into this directory instead of handle.dir. */
  dir?: string;
}
export interface RestoreBackupResponse {
  restored: true;
  dir: string;
}

export interface DeleteBackupRequest {
  handle: BackupHandle;
}
export interface DeleteBackupResponse {
  deleted: true;
  id: string;
}

export interface ExecRequest {
  cmd: string[];
  env?: Record<string, string>;
  cwd?: string;
}
export interface ExecResponse {
  exitCode: number;
  stdout: string;
  stderr: string;
}

export interface PreviewRequest {
  port: number;
}
export interface PreviewResponse {
  port: number;
  /** Path on this DO's fetch handler that proxies to the sandbox port. The hub signs/rewrites it. */
  path: string;
}

/** Request/response map, used to type the RPC surface and the HTTP dispatcher. */
export interface RpcMap {
  start: [StartRequest, StartResponse];
  stop: [StopRequest, StopResponse];
  status: [StatusRequest, StatusResponse];
  snapshot: [SnapshotRequest, SnapshotResponse];
  restore: [RestoreRequest, RestoreResponse];
  backup: [BackupRequest, BackupResponse];
  restoreBackup: [RestoreBackupRequest, RestoreBackupResponse];
  deleteBackup: [DeleteBackupRequest, DeleteBackupResponse];
  exec: [ExecRequest, ExecResponse];
  preview: [PreviewRequest, PreviewResponse];
}
