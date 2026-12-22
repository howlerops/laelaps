// Workspace logic: argument validation, the stopped/running state machine, and mapping of
// failures to typed results. Pure over a SandboxPort and a tiny key-value store, so it runs the
// same against FakeSandbox and the real sandbox.

import { keyShaped, type Outbound } from "./outbound";
import { SandboxPortError, type SandboxPort } from "./port";
import { parseTerminal, TERMINAL_CWD, TERMINAL_USER, terminalEnv, type PortTerminal } from "./terminal";
import {
  CREDENTIAL_LIMIT,
  HARNESS_CLAUDE_DIR,
  HARNESS_TOKEN_FILE,
  LOGIN_EXPORT_DIR,
  LOGIN_IMPORT_DIR,
  OBJECT_NAME,
  type ExportLoginResponse,
  type LoginStatusResponse,
  CREDENTIAL_PATH_LIMIT,
  type CredentialRule,
  type RefreshGrant,
  DEFAULT_SLEEP_AFTER_MS,
  INSTANCE_TYPES,
  MAX_SLEEP_AFTER_MS,
  MIN_SLEEP_AFTER_MS,
  SLEEP_DIRS,
  SLEEP_PREPARE_SCRIPT,
  SLEEP_RETRY_MS,
  START_MODES,
  WAKE_MARKER,
  WAKE_MARKER_ENV,
  type SleepEvent,
  type TouchResponse,
  type WakeResponse,
  type StartMode,
  type BackupHandle,
  type BackupResponse,
  type DeleteBackupResponse,
  type ErrorCode,
  type ExecResponse,
  HUB_INTERNAL_HOST,
  type InstanceType,
  type PreviewResponse,
  type Result,
  type RestoreBackupResponse,
  type RestoreResponse,
  type SnapshotResponse,
  type StartResponse,
  type StatusResponse,
  type StopResponse,
} from "./types";

export interface KvStore {
  get<T>(key: string): Promise<T | undefined>;
  put<T>(key: string, value: T): Promise<void>;
}

/**
 * Other workspaces of this Worker, for copying a Claude login (M4-008c). `self` is this DO's
 * name; `exportFrom` asks the DO named `name` for its login (its `exportLogin`). Only handles
 * cross: the token goes from R2 to the container, never through this object or the hub.
 */
export interface LoginSource {
  /** Undefined where the runtime does not give a DO its name: the hub's checks stand alone then. */
  self: string | undefined;
  exportFrom(name: string): Promise<Result<ExportLoginResponse>>;
}

/** The DO's alarm: one pending time, replaced by each call. */
export interface Scheduler {
  setAlarm(at: number): Promise<void>;
}

interface Persisted {
  image: string | null;
  instance: InstanceType | null;
  startedAt: number | null;
  lastSnapshotId: string | null;
  sleepAfterMs?: number;
  lastActivityAt?: number | null;
  /** The backups of the last sleep. While `sleptAt` is set the workspace is asleep. */
  sleepBackups?: BackupHandle[];
  sleptAt?: number | null;
  sleepLog?: SleepEvent[];
  /**
   * The hostnames this workspace may reach (M4-002), as the hub stored them. The container
   * starts with `enableInternet: false` either way; the outbound handler (M4-004) allows these.
   */
  egress?: string[];
  /** Whether the token file was there when last looked (M4-008c): `loginStatus` while asleep. */
  login?: { present: boolean; at: number };
}

const KEY = "workspace";
const DEFAULT_INSTANCE: InstanceType = "standard-2";
const EMPTY: Persisted = { image: null, instance: null, startedAt: null, lastSnapshotId: null };
const LOG_LIMIT = 20;

function sleepAfter(v: unknown): number {
  if (v === undefined) return DEFAULT_SLEEP_AFTER_MS;
  if (v === 0) return 0;
  if (typeof v !== "number" || !Number.isInteger(v) || v < MIN_SLEEP_AFTER_MS || v > MAX_SLEEP_AFTER_MS) {
    return bad(`sleepAfterMs must be 0 or an integer from ${MIN_SLEEP_AFTER_MS} to ${MAX_SLEEP_AFTER_MS}`);
  }
  return v;
}

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

class ArgError extends Error {
  constructor(
    readonly code: ErrorCode,
    message: string,
  ) {
    super(message);
  }
}

const bad = (m: string): never => {
  throw new ArgError("invalid_argument", m);
};
const state = (m: string): never => {
  throw new ArgError("invalid_state", m);
};

function obj(v: unknown, what: string): Record<string, unknown> {
  if (typeof v !== "object" || v === null || Array.isArray(v)) return bad(`${what} must be an object`);
  return v as Record<string, unknown>;
}

function str(v: unknown, what: string, max: number): string {
  if (typeof v !== "string" || v.length === 0) return bad(`${what} must be a non-empty string`);
  if (v.length > max) return bad(`${what} is longer than ${max} characters`);
  if (v.includes("\0")) return bad(`${what} must not contain NUL`);
  return v;
}

function optStr(v: unknown, what: string, max: number): string | undefined {
  return v === undefined ? undefined : str(v, what, max);
}

function absDir(v: unknown, what: string): string {
  const s = str(v, what, 4096);
  if (!s.startsWith("/")) return bad(`${what} must be an absolute path`);
  if (s.split("/").includes("..")) return bad(`${what} must not contain ..`);
  return s;
}

function instance(v: unknown): InstanceType {
  if (v === undefined) return DEFAULT_INSTANCE;
  if (typeof v === "string" && (INSTANCE_TYPES as readonly string[]).includes(v)) {
    return v as InstanceType;
  }
  return bad(`instance must be one of ${INSTANCE_TYPES.join(", ")}`);
}

function mode(v: unknown): StartMode {
  if (v === undefined) return "runner";
  if (typeof v === "string" && (START_MODES as readonly string[]).includes(v)) return v as StartMode;
  return bad(`mode must be one of ${START_MODES.join(", ")}`);
}

function env(v: unknown): Record<string, string> | undefined {
  if (v === undefined) return undefined;
  const o = obj(v, "env");
  const out: Record<string, string> = {};
  for (const [k, val] of Object.entries(o)) {
    if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(k)) return bad(`env key ${JSON.stringify(k)} is invalid`);
    if (typeof val !== "string" || val.includes("\0")) return bad(`env value for ${k} must be a string`);
    // Keys reach the sandbox only through the outbound handler (M4-004), never its env.
    if (keyShaped(k, val)) return bad(`env value for ${k} looks like an API key or token; bind it as a credential instead`);
    out[k] = val;
  }
  return out;
}

/** Most hostnames one workspace may allow out (M4-002). */
export const EGRESS_LIMIT = 64;
const HOSTNAME = /^(?=.{1,253}$)([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)(\.[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?)*$/;

/** The egress allowlist: lowercase hostnames, no duplicates, none added. Undefined keeps it. */
function egress(v: unknown): string[] | undefined {
  if (v === undefined) return undefined;
  if (!Array.isArray(v)) return bad("egress must be an array of hostnames");
  if (v.length > EGRESS_LIMIT) return bad(`egress has more than ${EGRESS_LIMIT} hostnames`);
  const out: string[] = [];
  for (const h of v) {
    if (typeof h !== "string" || !HOSTNAME.test(h)) return bad(`egress entry ${JSON.stringify(h)} is not a lowercase hostname`);
    if (!out.includes(h)) out.push(h);
  }
  return out;
}

const RULE_ID = /^[a-z0-9][a-z0-9_.-]{0,63}$/;
const HEADER = /^[a-z0-9][a-z0-9-]{0,63}$/;
const FORBIDDEN_HEADERS = new Set([
  "host",
  "content-length",
  "transfer-encoding",
  "connection",
  "upgrade",
  "te",
  "trailer",
  "keep-alive",
  "proxy-connection",
]);
const STORE_NAME = /^[A-Za-z0-9_-]{1,255}$/;

/** A path prefix: absolute, no query, fragment, escapes, dot segments or empty segments; `*` only as a last `/*`. */
function pathPrefix(v: unknown, what: string): string {
  const p = str(v, what, 512);
  if (p === "/*") return p;
  if (!p.startsWith("/")) return bad(`${what} must start with /`);
  const body = p.endsWith("/*") ? p.slice(0, -2) : p;
  if (/[\s?#%\\*]/.test(body) || /[\u0000-\u001f\u007f]/.test(body)) {
    return bad(`${what} must not contain whitespace, ?, #, %, \\ or * (except a last /*)`);
  }
  const segs = body.split("/").slice(1);
  if (segs.some((s, i) => s === "." || s === ".." || (s === "" && i < segs.length - 1))) {
    return bad(`${what} must not contain empty, . or .. segments`);
  }
  return p;
}

/** A header format with exactly one placeholder, `{}` or `{basic:USER}`. */
function headerFormat(v: unknown, what: string): string {
  const f = str(v, what, 256);
  if (/[\r\n\u0000]/.test(f)) return bad(`${what} must be one line`);
  const holes = (f.match(/\{\}/g) ?? []).length + (f.match(/\{basic:[^{}:]*\}/g) ?? []).length;
  const braces = (f.match(/[{}]/g) ?? []).length;
  if (holes !== 1 || braces !== 2) return bad(`${what} must hold exactly one {} or {basic:USER}`);
  return f;
}

/**
 * The credential rules of a start or wake (M4-004). Error messages name fields, never values:
 * the request may hold credentials.
 */
function credentials(v: unknown): CredentialRule[] | undefined {
  if (v === undefined) return undefined;
  if (!Array.isArray(v)) return bad("credentials must be an array");
  if (v.length > CREDENTIAL_LIMIT) return bad(`credentials has more than ${CREDENTIAL_LIMIT} rules`);
  const ids = new Set<string>();
  return v.map((raw, i) => {
    const what = `credentials[${i}]`;
    const o = obj(raw, what);
    const id = o["id"];
    if (typeof id !== "string" || !RULE_ID.test(id)) return bad(`${what}.id must be 1 to 64 of [a-z0-9_.-]`);
    if (ids.has(id)) return bad(`${what}.id is given twice`);
    ids.add(id);
    const host = o["host"];
    if (typeof host !== "string" || !HOSTNAME.test(host)) return bad(`${what}.host is not a lowercase hostname`);
    if (host === HUB_INTERNAL_HOST) return bad(`${what}.host must not be ${HUB_INTERNAL_HOST}`);
    const paths = o["paths"];
    if (!Array.isArray(paths) || paths.length === 0 || paths.length > CREDENTIAL_PATH_LIMIT) {
      return bad(`${what}.paths must hold 1 to ${CREDENTIAL_PATH_LIMIT} path prefixes`);
    }
    const header = o["header"];
    if (typeof header !== "string" || !HEADER.test(header) || FORBIDDEN_HEADERS.has(header)) {
      return bad(`${what}.header must be a lowercase header name other than host and hop-by-hop headers`);
    }
    const rule: CredentialRule = {
      id,
      host,
      paths: paths.map((p, j) => pathPrefix(p, `${what}.paths[${j}]`)),
      header,
      format: headerFormat(o["format"], `${what}.format`),
    };
    const value = o["value"];
    const secret = o["secret"];
    if ((value === undefined) === (secret === undefined)) return bad(`${what} needs exactly one of value and secret`);
    if (value !== undefined) {
      if (typeof value !== "string" || value.length === 0 || value.length > 8192 || /[\r\n\u0000]/.test(value)) {
        return bad(`${what}.value must be a one-line string of 1 to 8192 characters`);
      }
      rule.value = value;
    } else {
      if (typeof secret !== "string" || !STORE_NAME.test(secret)) return bad(`${what}.secret must be 1 to 255 of [A-Za-z0-9_-]`);
      rule.secret = secret;
    }
    const expiresMs = o["expiresMs"];
    if (expiresMs !== undefined) {
      if (!Number.isSafeInteger(expiresMs) || (expiresMs as number) <= 0) return bad(`${what}.expiresMs must be a time in ms`);
      if (value === undefined) return bad(`${what}.expiresMs goes with a value`);
      rule.expiresMs = expiresMs as number;
    }
    return rule;
  });
}

const GRANT = /^[A-Za-z0-9_-]{16,128}$/;
const WORKSPACE_ID = /^[A-Za-z0-9_.-]{1,128}$/;

/**
 * The refresh grant of a start or wake (M6-001b). Error messages name fields, never values: the
 * grant is a secret.
 */
function credentialRefresh(v: unknown): RefreshGrant | undefined {
  if (v === undefined) return undefined;
  const o = obj(v, "credentialRefresh");
  const { orgId, workspaceId, expiresMs, grant } = o;
  if (typeof orgId !== "string" || !WORKSPACE_ID.test(orgId)) return bad("credentialRefresh.orgId is not an org id");
  if (typeof workspaceId !== "string" || !WORKSPACE_ID.test(workspaceId)) return bad("credentialRefresh.workspaceId is not a workspace id");
  if (!Number.isSafeInteger(expiresMs) || (expiresMs as number) <= 0) return bad("credentialRefresh.expiresMs must be a time in ms");
  if (typeof grant !== "string" || !GRANT.test(grant)) return bad("credentialRefresh.grant is not a grant");
  return { orgId, workspaceId, expiresMs: expiresMs as number, grant };
}

/**
 * What the outbound handler gets: the allowlist plus every credential host, and the rules.
 * Undefined (egress fully off, only hub.internal) when the workspace has no allowlist and the
 * start brings no rules.
 */
function outboundOf(
  allow: string[] | undefined,
  rules: CredentialRule[] | undefined,
  refresh?: RefreshGrant,
): Outbound | undefined {
  // An empty allowlist with no rules allows nothing, as egress-off already does: no intercepts.
  if (!allow?.length && !rules?.length) return undefined;
  const hosts = [...(allow ?? [])];
  for (const r of rules ?? []) if (!hosts.includes(r.host)) hosts.push(r.host);
  // A grant is only of use with a rule it can refresh.
  const refreshable = refresh && rules?.some((r) => r.expiresMs !== undefined);
  return { allow: hosts, rules: rules ?? [], ...(refreshable ? { refresh } : {}) };
}

function handle(v: unknown): BackupHandle {
  const o = obj(v, "handle");
  const size = o["size"];
  if (typeof size !== "number" || !Number.isFinite(size) || size < 0) return bad("handle.size must be a number");
  const name = optStr(o["name"], "handle.name", 256);
  return {
    id: str(o["id"], "handle.id", 128),
    dir: absDir(o["dir"], "handle.dir"),
    size,
    sha256: str(o["sha256"], "handle.sha256", 128),
    format: str(o["format"], "handle.format", 64),
    ...(name ? { name } : {}),
  };
}

/**
 * Stages a source's token for a copy: only the token file, in a root-owned 0700 directory. A
 * fixed script: nothing from a request is in it.
 */
export const EXPORT_SCRIPT = `set -e; rm -rf ${LOGIN_EXPORT_DIR}; install -d -m 0700 ${LOGIN_EXPORT_DIR}; cp -p ${HARNESS_TOKEN_FILE} ${LOGIN_EXPORT_DIR}/oauth-token`;
/**
 * Moves a copied token into place and deletes everything else that was unpacked. The unpacked
 * directory is a staged export (the token at its top) or a source's sleep backup of its whole
 * config dir (the token under laelaps/): only the token file is kept, owned by harness, 0600.
 */
export const IMPORT_SCRIPT = `trap 'rm -rf ${LOGIN_IMPORT_DIR}' EXIT; f=${LOGIN_IMPORT_DIR}/oauth-token; [ -s "$f" ] || f=${LOGIN_IMPORT_DIR}/laelaps/oauth-token; [ -s "$f" ] || exit 3; install -d -o harness -g harness -m 0700 ${HARNESS_CLAUDE_DIR} ${HARNESS_CLAUDE_DIR}/laelaps && install -o harness -g harness -m 0600 "$f" ${HARNESS_TOKEN_FILE}`;

/**
 * Checks `loginFrom`: a workspace's DO name and, where this DO knows its own name, another
 * workspace of its org. The hub, the only caller of `start`, has already checked that both are
 * the same person's (owner_user_id) in one org.
 */
function loginFrom(v: unknown, logins: LoginSource | undefined): string | undefined {
  if (v === undefined) return undefined;
  if (!logins) return bad("this workspace cannot copy a login");
  const from = typeof v === "string" ? OBJECT_NAME.exec(v) : null;
  if (!from) return bad("loginFrom must be a workspace's object name");
  if (logins.self !== undefined) {
    const own = OBJECT_NAME.exec(logins.self);
    if (!own || from[1] !== own[1]) return bad("loginFrom must be a workspace of the same org");
    if (v === logins.self) return bad("loginFrom must be another workspace");
  }
  return v as string;
}

export class WorkspaceCore {
  constructor(
    private readonly port: SandboxPort,
    private readonly store: KvStore,
    private readonly now: () => number = Date.now,
    private readonly scheduler?: Scheduler,
    private readonly logins?: LoginSource,
  ) {}

  private idleAt(p: Persisted): number | null {
    if (!this.port.running || !p.sleepAfterMs || p.lastActivityAt == null) return null;
    return p.lastActivityAt + p.sleepAfterMs;
  }

  /** Records activity now and moves the sleep alarm. */
  private async active(p?: Persisted): Promise<Persisted> {
    const cur = p ?? (await this.load());
    const next = { ...cur, lastActivityAt: this.now() };
    await this.save(next);
    const at = this.idleAt(next);
    if (at !== null) await this.scheduler?.setAlarm(at);
    return next;
  }

  private log(p: Persisted, e: SleepEvent): Persisted {
    return { ...p, sleepLog: [...(p.sleepLog ?? []), e].slice(-LOG_LIMIT) };
  }

  private async load(): Promise<Persisted> {
    return (await this.store.get<Persisted>(KEY)) ?? { ...EMPTY };
  }

  private save(p: Persisted): Promise<void> {
    return this.store.put(KEY, p);
  }

  private async guard<T>(fn: () => Promise<T>): Promise<Result<T>> {
    try {
      return { ok: true, value: await fn() };
    } catch (e) {
      if (e instanceof ArgError) return { ok: false, error: { code: e.code, message: e.message } };
      if (e instanceof SandboxPortError) {
        const code: ErrorCode = e.code === "sandbox_error" ? "sandbox_error" : e.code;
        return { ok: false, error: { code, message: e.message } };
      }
      return { ok: false, error: { code: "internal", message: e instanceof Error ? e.message : String(e) } };
    }
  }

  private requireRunning(): void {
    if (!this.port.running) state("workspace is stopped; call start first");
  }

  start(req: unknown): Promise<Result<StartResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const image = str(o["image"], "image", 512);
      const inst = instance(o["instance"]);
      const m = mode(o["mode"]);
      const e = env(o["env"]);
      const after = sleepAfter(o["sleepAfterMs"]);
      const allow = egress(o["egress"]);
      const rules = credentials(o["credentials"]);
      const refresh = credentialRefresh(o["credentialRefresh"]);
      const from = loginFrom(o["loginFrom"], this.logins);
      if (this.port.running) state("workspace is already running");
      const before = await this.load();
      if (before.sleptAt != null) state("workspace is asleep; call wake, or stop to forget the sleep");
      // The source's login first (M4-008c): a source without one fails the start before anything
      // runs.
      let copy: ExportLoginResponse | undefined;
      if (from !== undefined && this.logins) {
        const exported = await this.logins.exportFrom(from);
        if (!exported.ok) {
          throw new ArgError(
            exported.error.code === "internal" ? "internal" : "invalid_state",
            `cannot copy the Claude login: ${exported.error.message}`,
          );
        }
        copy = exported.value;
      }
      // The env (with the machine credential) goes to the container and nowhere else; the
      // credentials go to the outbound handler's props and nowhere else (never stored).
      const outbound = outboundOf(allow ?? before.egress, rules, refresh);
      try {
        await this.port.start({ image, instance: inst, mode: m, ...(e ? { env: e } : {}), ...(outbound ? { outbound } : {}) });
        if (copy) await this.importLogin(copy.handle);
      } catch (err) {
        if (copy && this.port.running) await this.port.stop().catch(() => undefined);
        throw err;
      } finally {
        if (copy?.temporary) await this.port.deleteBackup(copy.handle).catch(() => undefined);
      }
      const p = await this.load();
      await this.active({
        ...p,
        image,
        instance: inst,
        startedAt: this.now(),
        sleepAfterMs: after,
        ...(allow ? { egress: allow } : {}),
        ...(copy ? { login: { present: true, at: this.now() } } : {}),
      });
      return { state: "running", image, instance: inst } as const;
    });
  }

  stop(_req?: unknown): Promise<Result<StopResponse>> {
    return this.guard(async () => {
      const wasRunning = this.port.running;
      if (wasRunning) await this.port.stop();
      const p = await this.load();
      // An explicit stop ends a sleep too: the next start is fresh. A stop while asleep keeps
      // the sleep backups (they hold the only copy, until the next sleep replaces them); a stop
      // after a wake deletes them, since the container they were restored into is gone.
      let sleepBackups = p.sleepBackups;
      if (p.sleptAt == null && sleepBackups?.length) {
        for (const h of sleepBackups) await this.port.deleteBackup(h).catch(() => undefined);
        sleepBackups = [];
      }
      await this.save({ ...p, sleepBackups, startedAt: null, sleptAt: null, lastActivityAt: null });
      return { state: "stopped", wasRunning } as const;
    });
  }

  status(_req?: unknown): Promise<Result<StatusResponse>> {
    return this.guard(async () => {
      const p = await this.load();
      const running = this.port.running;
      return {
        state: running ? "running" : "stopped",
        image: p.image,
        instance: p.instance,
        startedAt: running ? p.startedAt : null,
        lastSnapshotId: p.lastSnapshotId,
        asleep: !running && p.sleptAt != null,
        sleptAt: p.sleptAt ?? null,
        idleAt: this.idleAt(p),
        sleepLog: p.sleepLog ?? [],
      } as const;
    });
  }

  snapshot(req: unknown): Promise<Result<SnapshotResponse>> {
    return this.guard(async () => {
      const o = obj(req ?? {}, "request");
      const name = optStr(o["name"], "name", 256);
      this.requireRunning();
      const s = await this.port.snapshot(name);
      const p = await this.load();
      await this.active({ ...p, lastSnapshotId: s.id });
      return s;
    });
  }

  restore(req: unknown): Promise<Result<RestoreResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const id = str(o["id"], "id", 128);
      const m = mode(o["mode"]);
      const e = env(o["env"]);
      const rules = credentials(o["credentials"]);
      const refresh = credentialRefresh(o["credentialRefresh"]);
      const p = await this.load();
      const outbound = outboundOf(p.egress, rules, refresh);
      await this.port.startFromSnapshot({
        id,
        instance: p.instance ?? DEFAULT_INSTANCE,
        mode: m,
        ...(e ? { env: e } : {}),
        ...(outbound ? { outbound } : {}),
      });
      await this.active({ ...p, instance: p.instance ?? DEFAULT_INSTANCE, startedAt: this.now(), sleptAt: null });
      return { state: "running", restoredFrom: id } as const;
    });
  }

  backup(req: unknown): Promise<Result<BackupResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const dir = absDir(o["dir"], "dir");
      const name = optStr(o["name"], "name", 256);
      this.requireRunning();
      await this.active();
      return { handle: await this.port.backup(dir, name) };
    });
  }

  restoreBackup(req: unknown): Promise<Result<RestoreBackupResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const h = handle(o["handle"]);
      const dir = o["dir"] === undefined ? undefined : absDir(o["dir"], "dir");
      this.requireRunning();
      await this.active();
      await this.port.restoreBackup(h, dir);
      return { restored: true, dir: dir ?? h.dir } as const;
    });
  }

  /** Deletes a backup's object in R2. The container need not run; deleting twice is fine. */
  deleteBackup(req: unknown): Promise<Result<DeleteBackupResponse>> {
    return this.guard(async () => {
      const h = handle(obj(req, "request")["handle"]);
      await this.port.deleteBackup(h);
      return { deleted: true, id: h.id } as const;
    });
  }

  exec(req: unknown): Promise<Result<ExecResponse>> {
    return this.guard(async () => {
      const o = obj(req, "request");
      const cmd = o["cmd"];
      if (!Array.isArray(cmd) || cmd.length === 0 || cmd.length > 256) return bad("cmd must be a non-empty array of at most 256 strings");
      const argv = cmd.map((c, i) => str(c, `cmd[${i}]`, 65536));
      const e = env(o["env"]);
      const cwd = o["cwd"] === undefined ? undefined : absDir(o["cwd"], "cwd");
      this.requireRunning();
      await this.active();
      return this.port.exec(argv, { ...(e ? { env: e } : {}), ...(cwd ? { cwd } : {}) });
    });
  }

  preview(req: unknown): Promise<Result<PreviewResponse>> {
    return this.guard(async () => {
      const port = obj(req, "request")["port"];
      if (typeof port !== "number" || !Number.isInteger(port) || port < 1 || port > 65535) {
        return bad("port must be an integer in 1..65535");
      }
      this.requireRunning();
      await this.active();
      return { port, path: `/preview/${port}/` };
    });
  }

  /** Keeps a running workspace awake (the hub calls it while a turn runs). */
  touch(_req?: unknown): Promise<Result<TouchResponse>> {
    return this.guard(async () => {
      if (!this.port.running) return { state: "stopped", idleAt: null } as const;
      const p = await this.active();
      return { state: "running", idleAt: this.idleAt(p) } as const;
    });
  }

  /**
   * The DO's alarm. Sleeps a running workspace idle past its `sleepAfterMs`: backs up each of
   * SLEEP_DIRS, then stops it. A failed backup leaves it running (never stop without the data)
   * and tries again after SLEEP_RETRY_MS. Otherwise moves the alarm to the next idle time.
   */
  async onAlarm(): Promise<void> {
    let p = await this.load();
    if (!this.port.running || !p.sleepAfterMs || p.sleptAt != null) return;
    const at = this.idleAt(p);
    const now = this.now();
    if (at === null) return;
    if (now < at) {
      await this.scheduler?.setAlarm(at);
      return;
    }
    // An image built before a directory joined SLEEP_DIRS (Claude Code's, M4-008b; the other
    // agents', M4-009a) may lack it,
    // and a backup of a missing directory fails: make sure each exists, or the workspace would
    // never sleep. Best effort; a real failure shows in the backup below.
    await this.port.exec(["sh", "-c", SLEEP_PREPARE_SCRIPT], {}).catch(() => undefined);
    // What `loginStatus` answers while asleep (M4-008c).
    await this.lookForLogin().catch(() => undefined);
    p = await this.load();
    const backups: BackupHandle[] = [];
    for (const dir of SLEEP_DIRS) {
      const t0 = this.now();
      try {
        backups.push(await this.port.backup(dir, "sleep"));
        p = this.log(p, { event: "backup", at: this.now(), dir, ms: this.now() - t0 });
      } catch (e) {
        p = this.log(p, { event: "sleep_failed", at: this.now(), dir, error: message(e) });
        await this.save(p);
        // Drop the backups this attempt made, then try the whole sleep again later.
        for (const h of backups) await this.port.deleteBackup(h).catch(() => undefined);
        await this.scheduler?.setAlarm(this.now() + SLEEP_RETRY_MS);
        return;
      }
    }
    const t0 = this.now();
    try {
      await this.port.stop();
    } catch (e) {
      p = this.log(p, { event: "sleep_failed", at: this.now(), error: `stop: ${message(e)}` });
      await this.save(p);
      await this.scheduler?.setAlarm(this.now() + SLEEP_RETRY_MS);
      return;
    }
    p = this.log(p, { event: "stop", at: this.now(), ms: this.now() - t0 });
    // The previous sleep's backups are superseded now that these exist.
    for (const h of p.sleepBackups ?? []) await this.port.deleteBackup(h).catch(() => undefined);
    await this.save({ ...p, sleepBackups: backups, sleptAt: this.now(), startedAt: null, lastActivityAt: null });
  }

  /**
   * Wakes a sleeping workspace: starts the same image with `env` (in `runner` mode plus
   * SM_WAKE_MARKER, so the runner waits), restores every sleep backup, then creates the marker.
   * If a restore fails the container is stopped again and the workspace stays asleep.
   */
  wake(req: unknown): Promise<Result<WakeResponse>> {
    return this.guard(async () => {
      const o = obj(req ?? {}, "request");
      const m = mode(o["mode"]);
      const e = env(o["env"]);
      const rules = credentials(o["credentials"]);
      const refresh = credentialRefresh(o["credentialRefresh"]);
      let p = await this.load();
      if (this.port.running) state("workspace is already running");
      if (p.sleptAt == null || p.image === null) state("workspace is not asleep");
      const image = p.image as string;
      const inst = p.instance ?? DEFAULT_INSTANCE;
      const t0 = this.now();
      const mainEnv = m === "runner" ? { ...(e ?? {}), [WAKE_MARKER_ENV]: WAKE_MARKER } : e;
      const outbound = outboundOf(p.egress, rules, refresh);
      await this.port.start({
        image,
        instance: inst,
        mode: m,
        ...(mainEnv ? { env: mainEnv } : {}),
        ...(outbound ? { outbound } : {}),
      });
      p = this.log(p, { event: "wake_start", at: this.now(), ms: this.now() - t0 });
      const backups = p.sleepBackups ?? [];
      try {
        for (const h of backups) {
          const t1 = this.now();
          await this.port.restoreBackup(h);
          p = this.log(p, { event: "wake_restore", at: this.now(), dir: h.dir, ms: this.now() - t1 });
        }
        if (m === "runner") {
          const r = await this.port.exec(["touch", WAKE_MARKER], {});
          if (r.exitCode !== 0) throw new SandboxPortError("sandbox_error", `touch ${WAKE_MARKER} exited ${r.exitCode}: ${r.stderr.trim()}`);
        }
      } catch (err) {
        p = this.log(p, { event: "sleep_failed", at: this.now(), error: `wake: ${message(err)}` });
        await this.port.stop().catch(() => undefined);
        await this.save(p);
        throw err;
      }
      const wakeMs = this.now() - t0;
      p = this.log(p, { event: "wake_ready", at: this.now(), ms: wakeMs });
      await this.active({ ...p, sleptAt: null, startedAt: this.now() });
      return { state: "running", restored: backups.length, wakeMs } as const;
    });
  }

  /** Restores a copied login into this container and moves only the token into place. */
  private async importLogin(h: BackupHandle): Promise<void> {
    await this.port.restoreBackup(h, LOGIN_IMPORT_DIR);
    const r = await this.port.exec(["sh", "-c", IMPORT_SCRIPT], {});
    if (r.exitCode !== 0) {
      // The script prints nothing of the token; its exit code says which step failed.
      throw new SandboxPortError("sandbox_error", `moving the copied login into place exited ${r.exitCode}`);
    }
  }

  /** Looks for the token file in the running container and records what it found. */
  private async lookForLogin(): Promise<boolean> {
    const r = await this.port.exec(["test", "-s", HARNESS_TOKEN_FILE], {});
    const present = r.exitCode === 0;
    const p = await this.load();
    await this.save({ ...p, login: { present, at: this.now() } });
    return present;
  }

  /** After a terminal program ends (the token may have been made or deleted). Best effort. */
  async refreshLogin(): Promise<void> {
    if (this.port.running) await this.lookForLogin().catch(() => undefined);
  }

  /** Whether this workspace holds a Claude login a new workspace can copy (M4-008c). */
  loginStatus(_req?: unknown): Promise<Result<LoginStatusResponse>> {
    return this.guard(async () => {
      if (this.port.running) {
        const present = await this.lookForLogin();
        return { present, checkedAt: this.now() };
      }
      const p = await this.load();
      if (p.sleptAt == null) return { present: false, checkedAt: p.login?.at ?? null };
      return { present: p.login?.present === true, checkedAt: p.login?.at ?? null };
    });
  }

  /**
   * A copy of this workspace's login for a new workspace of the same Worker (M4-008c): while it
   * runs, a backup of only the token file (staged, backed up, unstaged); while it sleeps, its own
   * sleep backup of the config dir, from which the copier keeps only the token file. Stopped:
   * the login went with the container. Does not count as activity.
   */
  exportLogin(_req?: unknown): Promise<Result<ExportLoginResponse>> {
    return this.guard(async () => {
      const none = "the source workspace has no Claude token to copy: open its terminal, sign in (program=login), then run program=setup-token";
      if (this.port.running) {
        if (!(await this.lookForLogin())) state(none);
        const staged = await this.port.exec(["sh", "-c", EXPORT_SCRIPT], {});
        if (staged.exitCode !== 0) throw new SandboxPortError("sandbox_error", `staging the login exited ${staged.exitCode}`);
        try {
          return { handle: await this.port.backup(LOGIN_EXPORT_DIR, "login-copy"), temporary: true } as const;
        } finally {
          await this.port.exec(["rm", "-rf", LOGIN_EXPORT_DIR], {}).catch(() => undefined);
        }
      }
      const p = await this.load();
      if (p.sleptAt == null) state("the source workspace is stopped, and its login went with its container: start it and sign in again");
      if (p.login?.present !== true) state(none);
      const handle = (p.sleepBackups ?? []).find((h) => h.dir === HARNESS_CLAUDE_DIR);
      if (!handle) state("the source workspace's sleep backup has no Claude config dir");
      return { handle: handle as BackupHandle, temporary: false } as const;
    });
  }

  /**
   * Starts a terminal program (M4-008b, terminal.ts) for the DO's `/terminal` WebSocket: one of
   * the fixed Claude Code programs, as `harness`, in /workspace, in a pseudo-terminal. Counts as
   * activity. The caller joins it to the socket with `pumpTerminal`.
   */
  openTerminal(params: URLSearchParams): Promise<Result<PortTerminal>> {
    return this.guard(async () => {
      const spec = parseTerminal(params);
      if (typeof spec === "string") return bad(spec);
      this.requireRunning();
      const p = await this.active();
      return this.port.terminal(spec.argv, {
        env: terminalEnv((p.egress?.length ?? 0) > 0, spec.program),
        cwd: TERMINAL_CWD,
        user: TERMINAL_USER,
        cols: spec.cols,
        rows: spec.rows,
      });
    });
  }

  /** Activity from an open terminal: pushes the idle time out while the workspace runs. */
  async keepAwake(): Promise<void> {
    if (this.port.running) await this.active();
  }

  /** Proxy for `/preview/<port>/...` requests (the DO's fetch handler). */
  async proxyPreview(port: number, request: Request): Promise<Response> {
    if (!this.port.running) return new Response("workspace is stopped", { status: 409 });
    await this.active();
    try {
      return await this.port.fetchPort(port, request);
    } catch (e) {
      return new Response(e instanceof Error ? e.message : "preview failed", { status: 502 });
    }
  }
}
