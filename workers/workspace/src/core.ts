// Workspace logic: argument validation, the stopped/running state machine, and mapping of
// failures to typed results. Pure over a SandboxPort and a tiny key-value store, so it runs the
// same against FakeSandbox and the real sandbox.

import { answerExpiry, placeholderOf, readTokenBody, refusal, stripTokens, withRefreshToken, workspaceIdOf, type BorrowCheck } from "./borrow";
import { TREE_SCRIPT } from "./instructionguard";
import { keyShaped, type Outbound } from "./outbound";
import { SandboxPortError, type SandboxPort } from "./port";
import { parseTerminal, TERMINAL_CWD, TERMINAL_USER, terminalEnv, type PortTerminal } from "./terminal";
import {
  CREDENTIAL_LIMIT,
  HARNESS_CLAUDE_DIR,
  HARNESS_TOKEN_FILE,
  LOGIN_EXPORT_DIR,
  LOGIN_IMPORT_DIR,
  SETUP_EXPORT_DIR,
  SETUP_IMPORT_DIR,
  type SetupCopied,
  OBJECT_NAME,
  BORROW_BODY_LIMIT,
  BORROW_MIN_LEFT_MS,
  BORROW_PREFIX,
  OPENAI_TOKEN_HOST,
  OPENAI_TOKEN_PATH,
  type BorrowRefreshResponse,
  type ExportFilesResponse,
  type ForgetResponse,
  type ExportLoginRequest,
  type ExportLoginResponse,
  FORK_DIRS,
  HARNESS_KEPT_TOOLS_DIR,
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
  SLEEP_RECORD_DROP,
  SLEEP_RECORD_SCRIPT,
  SLEEP_RETRY_MS,
  keepFor,
  START_MODES,
  WAKE_MARKER,
  WAKE_MARKER_ENV,
  CODEX_AUTH_FILE,
  LOGIN_MISSING_CLEAR_SCRIPT,
  LOGIN_MISSING_SET_SCRIPT,
  type WakeLogin,
  WAKE_OWNERS_SCRIPT,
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
  exportFrom(name: string, req?: ExportLoginRequest): Promise<Result<ExportLoginResponse>>;
  /** Another workspace's files, for a fork of it (M4-013a): only backup handles come back. */
  filesFrom(name: string): Promise<Result<ExportFilesResponse>>;
}

/**
 * What a workspace needs to lend its ChatGPT session to copies (M4-009b, borrow.ts): its own DO
 * name, the hub's check of a copy (and the source's wake) and OpenAI's token endpoint.
 */
export interface Borrowing {
  self: string | undefined;
  /** Whether `copy` may borrow this workspace's session now; with `wake`, wakes this workspace if asleep. */
  check(copy: string, wake: boolean): Promise<BorrowCheck>;
  /** Sends a request to OpenAI (the DO's own fetch, not the sandbox's egress). */
  fetch(request: Request): Promise<Response>;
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
  /**
   * Whether the token file was there when last looked (M4-008c), and a ChatGPT sign-in to lend
   * (M4-009b): `loginStatus` while asleep.
   */
  login?: { present: boolean; at: number; chatgpt?: boolean };
  /**
   * The workspace whose ChatGPT session this one borrows (M4-009b): its DO name, set by a start
   * with `borrowChatgpt`, so a wake or restore gives the outbound handler the same source. A name,
   * never a credential.
   */
  borrow?: { source: string } | null;
  /**
   * The newest backup of /workspace made while it ran (a turn's checkpoint, M1A-012), or null
   * once a sleep backed /workspace up again. The hub owns it (its checkpoint row): never deleted
   * here. A container that stopped on its own wakes with it in place of the older sleep's (Dec 29).
   */
  lastWorkspaceBackup?: BackupHandle | null;
  /** When the DO found the container gone, stopped on its own; set until the next wake (Dec 29). */
  lostAt?: number | null;
}

const KEY = "workspace";
/** The project folder: the one a turn's checkpoint backs up. */
const WORKSPACE_DIR = "/workspace";
const DEFAULT_INSTANCE: InstanceType = "standard-2";
const EMPTY: Persisted = { image: null, instance: null, startedAt: null, lastSnapshotId: null };
const LOG_LIMIT = 20;
/** Dec 30: set (a time) once the workspace is deleted (`forget`); kept apart from KEY, so no save of an older state can clear it. */
const FORGOTTEN_KEY = "forgotten";
/** Dec 30: backups still to delete ([`PendingDelete`]), apart from KEY for the same reason. */
const TO_DELETE_KEY = "toDelete";
/** Dec 30: until when a copy or fork may still restore from a sleep backup this workspace lent while asleep. */
const LENT_KEY = "lentUntil";
/** How long a sleep backup lent to a copy or fork (exportLogin, exportFiles) is kept from a delete. */
export const LEND_MS = 15 * 60_000;
/** How long after a failed delete of a backup it is tried again. */
export const DELETE_RETRY_MS = 10 * 60_000;

/** A backup to delete: not before `notBefore`, tried `attempts` times so far. */
interface PendingDelete {
  handle: BackupHandle;
  notBefore: number;
  attempts: number;
  error?: string;
}

/** A list of backup handles, as the hub passes them back (`forget`'s `also`): at most 200. */
function backupList(v: unknown, field: string): BackupHandle[] {
  if (v === undefined) return [];
  if (!Array.isArray(v) || v.length > 200) return bad(`${field} must be a list of at most 200 backups`);
  return v.map((h, i) => {
    const o = obj(h, `${field}[${i}]`);
    const id = str(o["id"], `${field}[${i}].id`, 256);
    const dir = str(o["dir"], `${field}[${i}].dir`, 512);
    return { ...o, id, dir } as unknown as BackupHandle;
  });
}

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
  borrow?: string,
  check = true,
): Outbound | undefined {
  // An empty allowlist with no rules allows nothing, as egress-off already does: no intercepts.
  if (!allow?.length && !rules?.length) return undefined;
  const hosts = [...(allow ?? [])];
  for (const r of rules ?? []) if (!hosts.includes(r.host)) hosts.push(r.host);
  // A grant is only of use with a rule it can refresh.
  const refreshable = refresh && rules?.some((r) => r.expiresMs !== undefined);
  const id = borrow === undefined ? null : workspaceIdOf(borrow);
  return {
    allow: hosts,
    rules: rules ?? [],
    ...(refreshable ? { refresh } : {}),
    ...(borrow !== undefined && id !== null ? { borrow: { source: borrow, id } } : {}),
    ...(check ? {} : { pushCheck: false }),
  };
}

/** A wake's `newestCheckpoint` (Dec 29): `{handle, at}` with `at` an RFC 3339 time; anything else is none. */
function newestCheckpoint(value: unknown): { handle: BackupHandle; at: number } | undefined {
  if (value === undefined || value === null || typeof value !== "object") return undefined;
  const o = value as Record<string, unknown>;
  const at = typeof o["at"] === "string" ? Date.parse(o["at"]) : Number.NaN;
  if (!Number.isFinite(at)) return undefined;
  try {
    return { handle: handle(o["handle"]), at };
  } catch {
    return undefined;
  }
}

/** A request's `credentialCheck` (M4-014f): only `false` turns the push check off. */
function credentialCheck(value: unknown): boolean {
  if (value === undefined || value === null) return true;
  if (typeof value !== "boolean") bad("credentialCheck must be a boolean");
  return value as boolean;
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

/** Where a source stages a borrowed ChatGPT session's files for a copy (M4-009b), inside the export dir. */
export const OPENAI_EXPORT_DIR = `${LOGIN_EXPORT_DIR}/openai`;
/**
 * Stages a lending source's export (M4-009b): the export dir with its `openai/` dir, and the
 * Claude token file if there is one. `sm openai-borrow export` then writes the copy's ChatGPT
 * files into `openai/`, never the real refresh token. A fixed script.
 */
export const BORROW_EXPORT_SCRIPT = `set -e; rm -rf ${LOGIN_EXPORT_DIR}; install -d -m 0700 ${LOGIN_EXPORT_DIR} ${OPENAI_EXPORT_DIR}; if [ -s ${HARNESS_TOKEN_FILE} ]; then cp -p ${HARNESS_TOKEN_FILE} ${LOGIN_EXPORT_DIR}/oauth-token; fi`;
/**
 * A borrowing copy's import (M4-009b): the Claude token if the source had one (as IMPORT_SCRIPT,
 * but optional), then `sm openai-borrow import`, which installs Codex's, Teumi's and omp's files
 * for harness (0600) and refuses any that holds a real refresh token. Everything unpacked is
 * deleted after.
 */
export const BORROW_IMPORT_SCRIPT = `trap 'rm -rf ${LOGIN_IMPORT_DIR}' EXIT; f=${LOGIN_IMPORT_DIR}/oauth-token; if [ -s "$f" ]; then install -d -o harness -g harness -m 0700 ${HARNESS_CLAUDE_DIR} ${HARNESS_CLAUDE_DIR}/laelaps && install -o harness -g harness -m 0600 "$f" ${HARNESS_TOKEN_FILE} || exit 4; fi; sm openai-borrow import ${LOGIN_IMPORT_DIR}/openai`;

/**
 * Copy my setup (M4-008d): the runner stages, and installs, the source's settings files by its
 * own allowlist and filter (`sm setup-copy`, crates/runner/src/setup_copy.rs); this object only
 * names the fixed directories. Never a credential: the runner leaves sign-ins, tokens and keys
 * out, and the copy filters again on its side.
 */
export const SETUP_EXPORT_CMD: readonly string[] = ["sm", "setup-copy", "export", SETUP_EXPORT_DIR];
/** Installs a staged export's settings files for harness (from the restored login export). */
export const SETUP_IMPORT_CMD: readonly string[] = ["sm", "setup-copy", "import", SETUP_IMPORT_DIR];
/** Installs Claude Code's settings files from an asleep source's sleep backup of `~/.claude`. */
export const SETUP_IMPORT_CLAUDE_CMD: readonly string[] = ["sm", "setup-copy", "import-claude", LOGIN_IMPORT_DIR];

/** What `sm setup-copy import` printed: `{"files":N,"skipped":M}`, counts only. */
function setupCounts(stdout: string): SetupCopied {
  try {
    const v = JSON.parse(stdout.trim()) as { files?: unknown; skipped?: unknown };
    const count = (n: unknown) => (typeof n === "number" && Number.isInteger(n) && n >= 0 ? n : undefined);
    const files = count(v.files);
    const skipped = count(v.skipped);
    return { copied: true, ...(files !== undefined ? { files } : {}), ...(skipped !== undefined ? { skipped } : {}) };
  } catch {
    return { copied: true };
  }
}

/** The terminal programs a borrowing copy refuses (M4-009b): a second sign-in there would be another session. */
export const BORROWER_REFUSED_PROGRAMS: ReadonlySet<string> = new Set(["codex-login", "omp-login", "teumi-login"]);

/**
 * Checks `loginFrom`: a workspace's DO name and, where this DO knows its own name, another
 * workspace of its org. The hub, the only caller of `start`, has already checked that both are
 * the same person's (owner_user_id) in one org.
 */
function loginFrom(v: unknown, logins: LoginSource | undefined, field = "loginFrom"): string | undefined {
  if (v === undefined) return undefined;
  if (!logins) return bad(field === "loginFrom" ? "this workspace cannot copy a login" : "this workspace cannot be a fork");
  const from = typeof v === "string" ? OBJECT_NAME.exec(v) : null;
  if (!from) return bad(`${field} must be a workspace's object name`);
  if (logins.self !== undefined) {
    const own = OBJECT_NAME.exec(logins.self);
    if (!own || from[1] !== own[1]) return bad(`${field} must be a workspace of the same org`);
    if (v === logins.self) return bad(`${field} must be another workspace`);
  }
  return v as string;
}

/**
 * Run in a source before a fork's backups (M4-013a): makes each of FORK_DIRS it lacks (a backup
 * of a missing directory fails). The kept tools folder is made as harness, 0700, like
 * SLEEP_PREPARE_SCRIPT does; one that exists is left as it is.
 */
export const FORK_PREPARE_SCRIPT = `mkdir -p /workspace; [ -d ${HARNESS_KEPT_TOOLS_DIR} ] || install -d -o harness -g harness -m 0700 ${HARNESS_KEPT_TOOLS_DIR}`;

/** A refresh answer for a copy: `expires_in` the time still left on its access token. */
function lend(answer: Record<string, unknown>, expiresAt: number | null, now: number): BorrowRefreshResponse {
  const out = expiresAt === null ? answer : { ...answer, expires_in: Math.max(0, Math.floor((expiresAt - now) / 1000)) };
  return { status: 200, body: JSON.stringify(out), contentType: "application/json" };
}

export class WorkspaceCore {
  constructor(
    private readonly port: SandboxPort,
    private readonly store: KvStore,
    private readonly now: () => number = Date.now,
    private readonly scheduler?: Scheduler,
    private readonly logins?: LoginSource,
    private readonly borrowing?: Borrowing,
  ) {}

  /** Copies' refreshes, one at a time (M4-009b): the tail of the queue. */
  private borrowTail: Promise<unknown> = Promise.resolve();
  /**
   * The last refresh answer lent to copies (M4-009b), in this object's memory only, never in
   * storage: its refresh token is already the placeholder, so it holds no real refresh token.
   */
  private borrowCache: { answer: Record<string, unknown>; expiresAt: number } | undefined;

  private idleAt(p: Persisted): number | null {
    if (!this.port.running || !p.sleepAfterMs || p.lastActivityAt == null) return null;
    return p.lastActivityAt + p.sleepAfterMs;
  }

  /** Records activity now and moves the sleep alarm. */
  private async active(p?: Persisted): Promise<Persisted> {
    const cur = p ?? (await this.load());
    const next = { ...cur, lastActivityAt: this.now() };
    await this.save(next);
    await this.keep(next);
    const at = this.idleAt(next);
    if (at !== null) await this.scheduler?.setAlarm(at);
    return next;
  }

  /**
   * Sets the container's inactivity timeout (Dec 29). Without one Cloudflare stops the container
   * shortly after this DO goes quiet, with no sleep backup; a DO restarted by a deploy has none.
   * Best effort: a failure leaves the container as it was.
   */
  private async keep(p: Persisted): Promise<void> {
    if (!this.port.running) return;
    await this.port.keepAlive(keepFor(p.sleepAfterMs)).catch(() => undefined);
  }

  /** For the DO's constructor: a container still running after the DO restarted keeps its timeout. */
  async resumed(): Promise<void> {
    await this.keep(await this.load());
  }

  /**
   * A container that stopped on its own (it was started or woken, and neither slept nor was
   * stopped) is gone with its disk. Recorded as a sleep, so it can be woken from what was backed
   * up: the last sleep's backups, with the newest /workspace backup in place of the sleep's.
   * Every RPC that asks about the state looks first, so `status` says asleep, a wake works and a
   * stop keeps the backups (Dec 29: the Ideas computer answered "not asleep" and never came back).
   */
  private async settle(): Promise<Persisted> {
    const p = await this.load();
    if (this.port.running || p.sleptAt != null || p.startedAt == null || p.image === null) return p;
    const now = this.now();
    const lost = this.log({ ...p, sleptAt: now, lostAt: now, startedAt: null, lastActivityAt: null }, { event: "lost", at: now });
    await this.save(lost);
    return lost;
  }

  /**
   * What a wake restores: the sleep's backups, or for a lost container the newest of each (Dec 29).
   * The newest /workspace is the one this DO saw backed up last, else the hub's newest checkpoint
   * when it is newer than the last sleep (a container lost before this DO kept track).
   */
  private wakeBackups(p: Persisted, hubNewest?: { handle: BackupHandle; at: number }): BackupHandle[] {
    const slept = p.sleepBackups ?? [];
    if (p.lostAt == null) return slept;
    const lastSleep = Math.max(0, ...(p.sleepLog ?? []).filter((e) => e.event === "stop").map((e) => e.at));
    const fromHub = hubNewest && hubNewest.handle.dir === WORKSPACE_DIR && hubNewest.at > lastSleep ? hubNewest.handle : null;
    const newer = p.lastWorkspaceBackup ?? fromHub;
    if (!newer) return slept;
    return [newer, ...slept.filter((h) => h.dir !== newer.dir)];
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

  /** Whether the workspace was deleted (`forget`). */
  private async forgotten(): Promise<boolean> {
    return (await this.store.get<number>(FORGOTTEN_KEY)) != null;
  }

  /** Refuses with `invalid_state` once the workspace was deleted. */
  private async refuseForgotten(what: string): Promise<void> {
    if (await this.forgotten()) state(`${what}: the workspace was deleted`);
  }

  /**
   * Deletes a backup this object no longer needs; one that cannot be deleted now is kept to try
   * again (`drainDeletes`, from the alarm), never dropped (Dec 30).
   */
  private async dropBackup(handle: BackupHandle): Promise<void> {
    try {
      await this.port.deleteBackup(handle);
    } catch (e) {
      await this.queueDeletes([{ handle, notBefore: this.now() + DELETE_RETRY_MS, attempts: 1, error: message(e) }]);
    }
  }

  private async queueDeletes(add: PendingDelete[]): Promise<void> {
    if (add.length === 0) return;
    const queue = (await this.store.get<PendingDelete[]>(TO_DELETE_KEY)) ?? [];
    for (const d of add) {
      const i = queue.findIndex((q) => q.handle.id === d.handle.id);
      if (i >= 0) queue[i] = { ...d, notBefore: Math.max(queue[i]!.notBefore, d.notBefore), attempts: queue[i]!.attempts + d.attempts };
      else queue.push(d);
    }
    await this.store.put(TO_DELETE_KEY, queue);
    await this.scheduleDeletes(queue);
  }

  private async scheduleDeletes(queue: PendingDelete[]): Promise<void> {
    if (queue.length === 0) return;
    // The running container's own alarm comes at least every KEEP_CHECK_MS and drains too.
    if (this.port.running) return;
    await this.scheduler?.setAlarm(Math.max(this.now() + 1_000, Math.min(...queue.map((d) => d.notBefore))));
  }

  /** Deletes the queued backups that are due; those that fail wait DELETE_RETRY_MS more. */
  private async drainDeletes(): Promise<{ deleted: number; waiting: number }> {
    const queue = (await this.store.get<PendingDelete[]>(TO_DELETE_KEY)) ?? [];
    if (queue.length === 0) return { deleted: 0, waiting: 0 };
    const now = this.now();
    const left: PendingDelete[] = [];
    let deleted = 0;
    for (const d of queue) {
      if (d.notBefore > now) {
        left.push(d);
        continue;
      }
      try {
        await this.port.deleteBackup(d.handle);
        deleted += 1;
      } catch (e) {
        left.push({ ...d, notBefore: now + DELETE_RETRY_MS, attempts: d.attempts + 1, error: message(e) });
      }
    }
    // A delete queued while this ran is kept too.
    const meanwhile = ((await this.store.get<PendingDelete[]>(TO_DELETE_KEY)) ?? []).filter(
      (d) => !queue.some((q) => q.handle.id === d.handle.id),
    );
    const next = [...left, ...meanwhile];
    await this.store.put(TO_DELETE_KEY, next);
    await this.scheduleDeletes(next);
    return { deleted, waiting: next.length };
  }

  /**
   * Dec 30: the workspace is deleted. Stops it, and deletes its own sleep backups, asleep or
   * awake, and `also` (the hub's checkpoints of it). A sleep backup lent to a copy or a fork in
   * the last LEND_MS is kept until that copy can have restored it. One that cannot be deleted
   * now is tried again by the alarm. From now on it starts, wakes and lends nothing.
   */
  forget(req?: unknown): Promise<Result<ForgetResponse>> {
    return this.guard(async () => {
      const o = obj(req ?? {}, "request");
      const also = backupList(o["also"], "also");
      // First, so a sleep or wake under way sees it and keeps nothing.
      await this.store.put(FORGOTTEN_KEY, this.now());
      await this.borrowIdle();
      this.borrowCache = undefined;
      if (this.port.running) await this.port.stop();
      const p = await this.load();
      const lent = (await this.store.get<number>(LENT_KEY)) ?? 0;
      const own = p.sleepBackups ?? [];
      await this.save({ ...p, sleepBackups: [], startedAt: null, sleptAt: null, lastActivityAt: null, lostAt: null, lastWorkspaceBackup: null });
      await this.queueDeletes([
        ...own.map((handle) => ({ handle, notBefore: lent, attempts: 0 })),
        ...also.map((handle) => ({ handle, notBefore: 0, attempts: 0 })),
      ]);
      return await this.drainDeletes();
    });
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
      await this.refuseForgotten("cannot start");
      const o = obj(req, "request");
      const image = str(o["image"], "image", 512);
      const inst = instance(o["instance"]);
      const m = mode(o["mode"]);
      const e = env(o["env"]);
      const after = sleepAfter(o["sleepAfterMs"]);
      const allow = egress(o["egress"]);
      const rules = credentials(o["credentials"]);
      const refresh = credentialRefresh(o["credentialRefresh"]);
      const check = credentialCheck(o["credentialCheck"]);
      const from = loginFrom(o["loginFrom"], this.logins);
      const borrowChatgpt = o["borrowChatgpt"];
      if (borrowChatgpt !== undefined && typeof borrowChatgpt !== "boolean") bad("borrowChatgpt must be a boolean");
      const borrow = borrowChatgpt === true;
      if (borrow && from === undefined) bad("borrowChatgpt goes with loginFrom");
      if (borrow && this.logins?.self === undefined) bad("this workspace cannot borrow a ChatGPT sign-in");
      const copySetup = o["copySetup"];
      if (copySetup !== undefined && typeof copySetup !== "boolean") bad("copySetup must be a boolean");
      const setupWanted = copySetup === true;
      if (setupWanted && from === undefined) bad("copySetup goes with loginFrom");
      const forkOf = loginFrom(o["forkFrom"], this.logins, "forkFrom");
      if (this.port.running) state("workspace is already running");
      const before = await this.settle();
      if (before.sleptAt != null) state("workspace is asleep; call wake, or stop to forget the sleep");
      // The source's login first (M4-008c): a source without one fails the start before anything
      // runs. Borrowing its ChatGPT session too (M4-009b), the Claude token is optional.
      let copy: ExportLoginResponse | undefined;
      if (from !== undefined && this.logins) {
        const exported = await this.logins.exportFrom(from, {
          ...(borrow ? { chatgpt: true, copy: this.logins.self as string } : {}),
          ...(setupWanted ? { setup: true } : {}),
        });
        if (!exported.ok) {
          throw new ArgError(
            exported.error.code === "internal" ? "internal" : "invalid_state",
            borrow
              ? `cannot borrow the ChatGPT sign-in: ${exported.error.message}`
              : `cannot copy the Claude login: ${exported.error.message}`,
          );
        }
        copy = exported.value;
        if (borrow && copy.chatgpt !== true) {
          if (copy.temporary) await this.dropBackup(copy.handle);
          throw new ArgError("invalid_state", "cannot borrow the ChatGPT sign-in: the source lent none");
        }
      }
      // A fork's files (M4-013a): asked for after the login, so a source without one fails first.
      let files: ExportFilesResponse | undefined;
      if (forkOf !== undefined && this.logins) {
        const exported = await this.logins.filesFrom(forkOf).catch((err: unknown) => ({ ok: false, error: { code: "internal", message: message(err) } }) as const);
        if (!exported.ok) {
          if (copy?.temporary) await this.dropBackup(copy.handle);
          throw new ArgError(exported.error.code === "internal" ? "internal" : "invalid_state", `cannot copy the workspace's files: ${exported.error.message}`);
        }
        files = exported.value;
      }
      // The env (with the machine credential) goes to the container and nowhere else; the
      // credentials go to the outbound handler's props and nowhere else (never stored). A fork's
      // runner waits for the marker, as after a wake, until the files are in place.
      const waits = files !== undefined && m === "runner";
      const mainEnv = waits ? { ...(e ?? {}), [WAKE_MARKER_ENV]: WAKE_MARKER } : e;
      const outbound = outboundOf(allow ?? before.egress, rules, refresh, borrow ? from : undefined, check);
      let setup: SetupCopied | undefined;
      try {
        await this.port.start({ image, instance: inst, mode: m, ...(mainEnv ? { env: mainEnv } : {}), ...(outbound ? { outbound } : {}) });
        for (const h of files?.handles ?? []) await this.port.restoreBackup(h);
        if (copy) setup = await this.importLogin(copy, borrow, setupWanted);
        if (waits) {
          const r = await this.port.exec(["touch", WAKE_MARKER], {});
          if (r.exitCode !== 0) throw new SandboxPortError("sandbox_error", `touch ${WAKE_MARKER} exited ${r.exitCode}: ${r.stderr.trim()}`);
        }
      } catch (err) {
        if ((copy || files) && this.port.running) await this.port.stop().catch(() => undefined);
        throw err;
      } finally {
        if (copy?.temporary) await this.dropBackup(copy.handle);
        if (files?.temporary) for (const h of files.handles) await this.dropBackup(h);
      }
      if (await this.forgotten()) {
        await this.port.stop().catch(() => undefined);
        state("workspace was deleted while it started");
      }
      const p = await this.load();
      await this.active({
        ...p,
        image,
        instance: inst,
        startedAt: this.now(),
        sleepAfterMs: after,
        lastWorkspaceBackup: null,
        lostAt: null,
        ...(allow ? { egress: allow } : {}),
        ...(copy ? { login: { present: copy.claude !== false, at: this.now(), chatgpt: false } } : {}),
        borrow: borrow ? { source: from as string } : null,
      });
      return {
        state: "running",
        image,
        instance: inst,
        ...(setupWanted ? { setup: setup ?? { copied: false } } : {}),
        ...(files ? { forked: { dirs: files.handles.length } } : {}),
      } as const;
    });
  }

  stop(_req?: unknown): Promise<Result<StopResponse>> {
    return this.guard(async () => {
      // Never under a copy's refresh (M4-009b): it writes the rotated tokens into this container.
      await this.borrowIdle();
      this.borrowCache = undefined;
      const wasRunning = this.port.running;
      if (wasRunning) await this.port.stop();
      // A container that stopped on its own counts as asleep here: its backups are kept.
      const p = wasRunning ? await this.load() : await this.settle();
      // An explicit stop ends a sleep too: the next start is fresh. A stop while asleep keeps
      // the sleep backups (they hold the only copy, until the next sleep replaces them); a stop
      // after a wake deletes them, since the container they were restored into is gone.
      let sleepBackups = p.sleepBackups;
      if (p.sleptAt == null && sleepBackups?.length) {
        for (const h of sleepBackups) await this.dropBackup(h);
        sleepBackups = [];
      }
      await this.save({ ...p, sleepBackups, startedAt: null, sleptAt: null, lastActivityAt: null, lostAt: null, lastWorkspaceBackup: null });
      return { state: "stopped", wasRunning } as const;
    });
  }

  status(_req?: unknown): Promise<Result<StatusResponse>> {
    return this.guard(async () => {
      const p = await this.settle();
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
        backupsToDelete: ((await this.store.get<PendingDelete[]>(TO_DELETE_KEY)) ?? []).length,
        deleted: await this.forgotten(),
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
      const check = credentialCheck(o["credentialCheck"]);
      const p = await this.load();
      const outbound = outboundOf(p.egress, rules, refresh, p.borrow?.source, check);
      await this.port.startFromSnapshot({
        id,
        instance: p.instance ?? DEFAULT_INSTANCE,
        mode: m,
        ...(e ? { env: e } : {}),
        ...(outbound ? { outbound } : {}),
      });
      await this.active({ ...p, instance: p.instance ?? DEFAULT_INSTANCE, startedAt: this.now(), sleptAt: null, lostAt: null, lastWorkspaceBackup: null });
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
      const made = await this.port.backup(dir, name);
      if (dir === WORKSPACE_DIR) await this.save({ ...(await this.load()), lastWorkspaceBackup: made });
      return { handle: made };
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
      // A checkpoint put back: /workspace is that backup's now (a lost container comes back to it).
      if ((dir ?? h.dir) === WORKSPACE_DIR) await this.save({ ...(await this.load()), lastWorkspaceBackup: h });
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
      if (!this.port.running) {
        await this.settle();
        return { state: "stopped", idleAt: null } as const;
      }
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
    // Never sleep under a copy's refresh (M4-009b): it writes the rotated tokens into this container.
    await this.borrowIdle();
    // Dec 30: backups waiting to be deleted go first, whatever else the alarm is for.
    await this.drainDeletes();
    if (await this.forgotten()) return;
    let p = await this.load();
    if (!this.port.running) {
      await this.settle();
      return;
    }
    await this.keep(p);
    if (!p.sleepAfterMs || p.sleptAt != null) return;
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
    // What was running, for the note after the wake (Dec 29). Best effort.
    await this.port.exec(["sh", "-c", SLEEP_RECORD_SCRIPT], {}).catch(() => undefined);
    // What `loginStatus` answers while asleep (M4-008c, M4-009b).
    await this.lookForLogins().catch(() => undefined);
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
        for (const h of backups) await this.dropBackup(h);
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
    // Dec 30: deleted while it slept: what this sleep made goes too, and nothing is kept.
    if (await this.forgotten()) {
      for (const h of backups) await this.dropBackup(h);
      return;
    }
    // The previous sleep's backups are superseded now that these exist.
    for (const h of p.sleepBackups ?? []) await this.dropBackup(h);
    await this.save({ ...p, sleepBackups: backups, sleptAt: this.now(), startedAt: null, lastActivityAt: null, lastWorkspaceBackup: null, lostAt: null });
  }

  /**
   * Wakes a sleeping workspace: starts the same image with `env` (in `runner` mode plus
   * SM_WAKE_MARKER, so the runner waits), makes the sleep folders, restores every sleep backup,
   * then creates the marker.
   * If a restore fails the container is stopped again and the workspace stays asleep.
   */
  wake(req: unknown): Promise<Result<WakeResponse>> {
    return this.guard(async () => {
      await this.refuseForgotten("cannot wake");
      const o = obj(req ?? {}, "request");
      const m = mode(o["mode"]);
      const e = env(o["env"]);
      const rules = credentials(o["credentials"]);
      const refresh = credentialRefresh(o["credentialRefresh"]);
      const check = credentialCheck(o["credentialCheck"]);
      const hubNewest = newestCheckpoint(o["newestCheckpoint"]);
      // Dec 29: the sign-in the workspace was given, checked by the hub (same owner, the source
      // not archived), to copy again if a lost container took it; `loginLost` when the hub found
      // the source gone.
      const from = loginFrom(o["loginFrom"], this.logins);
      const borrowChatgpt = o["borrowChatgpt"];
      if (borrowChatgpt !== undefined && typeof borrowChatgpt !== "boolean") bad("borrowChatgpt must be a boolean");
      const borrow = borrowChatgpt === true;
      if (borrow && from === undefined) bad("borrowChatgpt goes with loginFrom");
      const loginLost = o["loginLost"];
      if (loginLost !== undefined && typeof loginLost !== "boolean") bad("loginLost must be a boolean");
      if (loginLost === true && from !== undefined) bad("loginLost goes without loginFrom");
      if (this.port.running) state("workspace is already running");
      let p = await this.settle();
      if (p.sleptAt == null || p.image === null) state("workspace is not asleep");
      // M4-001h: a newer default image the hub moves this workspace to; its sleep folders are
      // restored onto it. Kept only once the wake works: a failed one leaves the old image.
      const image = o["image"] === undefined ? (p.image as string) : str(o["image"], "image", 512);
      const inst = p.instance ?? DEFAULT_INSTANCE;
      const t0 = this.now();
      const mainEnv = m === "runner" ? { ...(e ?? {}), [WAKE_MARKER_ENV]: WAKE_MARKER } : e;
      const outbound = outboundOf(p.egress, rules, refresh, p.borrow?.source, check);
      await this.port.start({
        image,
        instance: inst,
        mode: m,
        ...(mainEnv ? { env: mainEnv } : {}),
        ...(outbound ? { outbound } : {}),
      });
      p = this.log(p, { event: "wake_start", at: this.now(), ms: this.now() - t0 });
      const backups = this.wakeBackups(p, hubNewest);
      let login: WakeLogin | undefined;
      try {
        // A restore needs its folder's parent: the image may lack one that sleep made, like
        // /home/harness/.config/laelaps for claude-driven (M4-009e), and the restore then fails
        // with ENOENT (Dec 25). Make every SLEEP_DIRS folder first, as sleep does.
        const prep = await this.port.exec(["sh", "-c", SLEEP_PREPARE_SCRIPT], {});
        if (prep.exitCode !== 0) throw new SandboxPortError("sandbox_error", `making the sleep folders exited ${prep.exitCode}: ${prep.stderr.trim()}`);
        for (const h of backups) {
          const t1 = this.now();
          await this.port.restoreBackup(h);
          p = this.log(p, { event: "wake_restore", at: this.now(), dir: h.dir, ms: this.now() - t1 });
        }
        // Woken from older backups, the record is not of what ran last: the note then says only
        // that programs stopped (Dec 29). Best effort.
        if (p.lostAt != null) await this.port.exec([...SLEEP_RECORD_DROP], {}).catch(() => undefined);
        // Best effort: a failure here leaves the owners as the restore made them.
        const owners = await this.port.exec(["sh", "-c", WAKE_OWNERS_SCRIPT], {}).catch(() => null);
        const fixed = owners?.exitCode === 0 ? Number.parseInt(owners.stdout.trim(), 10) : Number.NaN;
        p = this.log(p, { event: "wake_owners", at: this.now(), ...(Number.isFinite(fixed) ? { fixed } : { error: "owner check failed" }) });
        // Before the runner goes on, so its first task finds the sign-in, or the note that it is gone.
        if (from !== undefined || loginLost === true) {
          login = await this.wakeLogin(from, borrow && p.borrow?.source === from);
          p = this.log(p, { event: "wake_login", at: this.now(), login });
        }
        if (m === "runner") {
          const r = await this.port.exec(["touch", WAKE_MARKER], {});
          if (r.exitCode !== 0) throw new SandboxPortError("sandbox_error", `touch ${WAKE_MARKER} exited ${r.exitCode}: ${r.stderr.trim()}`);
        }
      } catch (err) {
        p = this.log(p, { event: "sleep_failed", at: this.now(), error: `wake: ${message(err)}` });
        await this.port.stop().catch(() => undefined);
        // Dec 30: deleted during the wake: its state was cleared, so this older copy of it stays out.
        if (!(await this.forgotten())) await this.save(p);
        throw err;
      }
      if (await this.forgotten()) {
        await this.port.stop().catch(() => undefined);
        state("workspace was deleted while it woke");
      }
      const wakeMs = this.now() - t0;
      p = this.log(p, { event: "wake_ready", at: this.now(), ms: wakeMs });
      // The restored /workspace is the newest backup of it now (Dec 29).
      const workspace = backups.find((h) => h.dir === WORKSPACE_DIR);
      await this.active({ ...p, image, sleptAt: null, startedAt: this.now(), lostAt: null, lastWorkspaceBackup: p.lostAt != null ? (workspace ?? null) : (p.lastWorkspaceBackup ?? null) });
      return { state: "running", restored: backups.length, wakeMs, ...(login ? { login } : {}) } as const;
    });
  }

  /**
   * Dec 29: on a wake, the sign-in this workspace was given. One that is there is left as it is;
   * a missing one (a lost container comes back with /workspace only) is copied again from
   * `from`, as at a start but without the settings. When it cannot be, the runner gets a note
   * (LOGIN_MISSING_FILE) and its next task asks the person to sign in again. Never fails the
   * wake: the files and the conversation come back either way.
   */
  private async wakeLogin(from: string | undefined, borrow: boolean): Promise<WakeLogin> {
    const note = async (missing: boolean) => {
      await this.port.exec(["sh", "-c", missing ? LOGIN_MISSING_SET_SCRIPT : LOGIN_MISSING_CLEAR_SCRIPT], {}).catch(() => undefined);
    };
    const there = await this.port.exec(["test", "-s", borrow ? CODEX_AUTH_FILE : HARNESS_TOKEN_FILE], {}).catch(() => null);
    if (there?.exitCode === 0) {
      await note(false);
      return "kept";
    }
    if (from === undefined || !this.logins) {
      await note(true);
      return "missing";
    }
    let copy: ExportLoginResponse | undefined;
    try {
      const exported = await this.logins.exportFrom(from, borrow ? { chatgpt: true, copy: this.logins.self as string } : {});
      if (!exported.ok || (borrow && exported.value.chatgpt !== true)) {
        if (exported.ok && exported.value.temporary) await this.dropBackup(exported.value.handle);
        await note(true);
        return "missing";
      }
      copy = exported.value;
      await this.importLogin(copy, borrow, false);
    } catch {
      await note(true);
      return "missing";
    } finally {
      if (copy?.temporary) await this.dropBackup(copy.handle);
    }
    await note(false);
    return "copied";
  }

  /**
   * Restores a copied login into this container and moves only the token into place; borrowing
   * (M4-009b), also installs the borrowed ChatGPT session's files; with `setup` (M4-008d), first
   * installs the source's settings files from the same restore (best effort: a failure there
   * leaves the start as it was, and the answer says it was not copied). The login's import script
   * then deletes everything that was restored.
   */
  private async importLogin(copy: ExportLoginResponse, borrow: boolean, setup: boolean): Promise<SetupCopied | undefined> {
    await this.port.restoreBackup(copy.handle, LOGIN_IMPORT_DIR);
    let copied: SetupCopied | undefined;
    if (setup) {
      const cmd = copy.setup === "staged" ? SETUP_IMPORT_CMD : copy.setup === "claude" ? SETUP_IMPORT_CLAUDE_CMD : null;
      copied = { copied: false };
      if (cmd) {
        const r = await this.port.exec([...cmd], {}).catch(() => null);
        if (r && r.exitCode === 0) copied = setupCounts(r.stdout);
      }
    }
    const r = await this.port.exec(["sh", "-c", borrow ? BORROW_IMPORT_SCRIPT : IMPORT_SCRIPT], {});
    if (r.exitCode !== 0) {
      // The script prints nothing of the token; its exit code says which step failed.
      throw new SandboxPortError("sandbox_error", `moving the copied login into place exited ${r.exitCode}`);
    }
    return copied;
  }

  /**
   * Stages the settings files for a copy into the export dir (M4-008d), after the login's own
   * staging. Best effort: an image without `sm setup-copy`, or a failure, stages none (and leaves
   * no half-made dir behind). Nothing of the files is read here.
   */
  private async stageSetup(): Promise<boolean> {
    const r = await this.port.exec([...SETUP_EXPORT_CMD], {}).catch(() => null);
    if (r && r.exitCode === 0) return true;
    await this.port.exec(["rm", "-rf", SETUP_EXPORT_DIR], {}).catch(() => undefined);
    return false;
  }

  /** Looks for the token file in the running container and records what it found. */
  private async lookForLogin(): Promise<boolean> {
    const r = await this.port.exec(["test", "-s", HARNESS_TOKEN_FILE], {});
    const present = r.exitCode === 0;
    const p = await this.load();
    await this.save({ ...p, login: { ...p.login, present, at: this.now() } });
    return present;
  }

  /**
   * Looks for a ChatGPT sign-in this workspace may lend (M4-009b): its own Codex sign-in with a
   * real refresh token (`sm openai-borrow check`; a borrowed one does not count). Records it.
   */
  private async lookForChatgpt(): Promise<boolean> {
    const r = await this.port.exec(["sm", "openai-borrow", "check"], {});
    const chatgpt = r.exitCode === 0;
    const p = await this.load();
    await this.save({ ...p, login: { present: p.login?.present === true, at: this.now(), chatgpt } });
    return chatgpt;
  }

  private async lookForLogins(): Promise<{ present: boolean; chatgpt: boolean }> {
    const present = await this.lookForLogin();
    const chatgpt = await this.lookForChatgpt();
    return { present, chatgpt };
  }

  /** After a terminal program ends (the token may have been made or deleted). Best effort. */
  async refreshLogin(): Promise<void> {
    // A new sign-in in the terminal: never lend an answer of the old one again.
    this.borrowCache = undefined;
    if (this.port.running) await this.lookForLogins().catch(() => undefined);
  }

  /**
   * M4-014e, for the outbound handler's push check only: the AGENTS.md and CLAUDE.md files in the
   * tree of pushed commit `sha` (from the clone that has it) and the runner's list of approved
   * contents, as instructionguard.ts's TREE_SCRIPT prints them. Not on the HTTP surface, and it
   * does not count as activity.
   */
  async instructionTree(sha: string): Promise<string> {
    if (!/^[0-9a-f]{40}$/.test(sha)) throw new Error("not a commit id");
    if (!this.port.running) throw new Error("the workspace is not running");
    const out = await this.port.exec(["sh", "-c", TREE_SCRIPT, "sh", sha], {});
    if (out.exitCode !== 0) throw new Error(`listing the pushed files exited ${out.exitCode}`);
    return out.stdout;
  }

  /**
   * Whether this workspace holds a Claude login a new workspace can copy (M4-008c), and a ChatGPT
   * sign-in it can lend (M4-009b).
   */
  loginStatus(_req?: unknown): Promise<Result<LoginStatusResponse>> {
    return this.guard(async () => {
      if (this.port.running) {
        const { present, chatgpt } = await this.lookForLogins();
        return { present, chatgpt, checkedAt: this.now() };
      }
      const p = await this.load();
      if (p.sleptAt == null) return { present: false, chatgpt: false, checkedAt: p.login?.at ?? null };
      return { present: p.login?.present === true, chatgpt: p.login?.chatgpt === true, checkedAt: p.login?.at ?? null };
    });
  }

  /**
   * A copy of this workspace's login for a new workspace of the same Worker (M4-008c): while it
   * runs, a backup of only the token file (staged, backed up, unstaged); while it sleeps, its own
   * sleep backup of the config dir, from which the copier keeps only the token file. Stopped:
   * the login went with the container. Does not count as activity.
   */
  exportLogin(req?: unknown): Promise<Result<ExportLoginResponse>> {
    return this.guard(async () => {
      const o = obj(req ?? {}, "request");
      const chatgpt = o["chatgpt"];
      if (chatgpt !== undefined && typeof chatgpt !== "boolean") bad("chatgpt must be a boolean");
      const setupAsked = o["setup"];
      if (setupAsked !== undefined && typeof setupAsked !== "boolean") bad("setup must be a boolean");
      const setup = setupAsked === true;
      await this.refuseForgotten("cannot copy its login");
      if (chatgpt === true) return this.lendChatgpt(o["copy"], setup);
      const none = "the source workspace has no Claude token to copy: open its terminal, sign in (program=login), then run program=setup-token";
      if (this.port.running) {
        if (!(await this.lookForLogin())) state(none);
        const staged = await this.port.exec(["sh", "-c", EXPORT_SCRIPT], {});
        if (staged.exitCode !== 0) throw new SandboxPortError("sandbox_error", `staging the login exited ${staged.exitCode}`);
        try {
          const withSetup = setup && (await this.stageSetup());
          return {
            handle: await this.port.backup(LOGIN_EXPORT_DIR, "login-copy"),
            temporary: true,
            ...(withSetup ? { setup: "staged" as const } : {}),
          };
        } finally {
          await this.port.exec(["rm", "-rf", LOGIN_EXPORT_DIR], {}).catch(() => undefined);
        }
      }
      const p = await this.load();
      if (p.sleptAt == null) state("the source workspace is stopped, and its login went with its container: start it and sign in again");
      if (p.login?.present !== true) state(none);
      const handle = (p.sleepBackups ?? []).find((h) => h.dir === HARNESS_CLAUDE_DIR);
      if (!handle) state("the source workspace's sleep backup has no Claude config dir");
      // Dec 30: a delete of this workspace keeps it until the copier can have restored it.
      await this.store.put(LENT_KEY, this.now() + LEND_MS);
      // Asleep, only Claude Code's settings can come (M4-008d): from this same backup, by the
      // copier's filter. The other agents' dirs hold sign-ins a copy must never unpack.
      return { handle: handle as BackupHandle, temporary: false, ...(setup ? { setup: "claude" as const } : {}) };
    });
  }

  /**
   * A copy of this workspace's files for a fork (M4-013a): FORK_DIRS, the project files and the
   * kept tools. While it runs, a backup of each made for the fork (the fork deletes them once
   * restored); while it sleeps, its own sleep backups of those directories (left alone). Stopped:
   * the files went with the container. Never a sign-in or the runner's state. Does not count as
   * activity. Only this Worker's DOs call it, DO to DO.
   */
  exportFiles(_req?: unknown): Promise<Result<ExportFilesResponse>> {
    return this.guard(async () => {
      await this.refuseForgotten("cannot be forked");
      if (this.port.running) {
        await this.port.exec(["sh", "-c", FORK_PREPARE_SCRIPT], {}).catch(() => undefined);
        const handles: BackupHandle[] = [];
        try {
          for (const dir of FORK_DIRS) handles.push(await this.port.backup(dir, "fork"));
        } catch (err) {
          for (const h of handles) await this.dropBackup(h);
          throw err;
        }
        return { handles, temporary: true };
      }
      const p = await this.load();
      if (p.sleptAt == null) state("the workspace to fork is stopped, and its files went with its container: start it first");
      const handles = (p.sleepBackups ?? []).filter((h) => FORK_DIRS.includes(h.dir));
      if (!handles.some((h) => h.dir === "/workspace")) state("the workspace to fork has no backup of its project files");
      // Dec 30: a delete of this workspace keeps them until the fork can have restored them.
      await this.store.put(LENT_KEY, this.now() + LEND_MS);
      return { handles, temporary: false };
    });
  }

  /**
   * A copy of this workspace's logins that borrows its ChatGPT session (M4-009b): staged in the
   * running container (woken through the hub if asleep: only a running source can make the copy's
   * files without its real refresh token), the Claude token if there is one, and the files
   * `sm openai-borrow export` writes with the placeholder naming this workspace. Only a backup
   * handle leaves this object.
   */
  private async lendChatgpt(copyName: unknown, setup = false): Promise<ExportLoginResponse> {
    const self = this.borrowing?.self;
    const id = self === undefined ? null : workspaceIdOf(self);
    if (!this.borrowing || self === undefined || id === null) return state("this workspace cannot lend its ChatGPT sign-in");
    const copy = typeof copyName === "string" ? OBJECT_NAME.exec(copyName) : null;
    const own = OBJECT_NAME.exec(self);
    if (!copy || !own || copy[1] !== own[1] || copyName === self) return bad("copy must be another workspace of the same org");
    if (!this.port.running) {
      const p = await this.load();
      if (p.sleptAt == null) state("the source workspace is stopped, and its sign-ins went with its container: start it and sign in again");
      const woke = await this.borrowing.check(copyName as string, true);
      if (!woke.ok) state(`the source workspace is asleep and could not be woken: ${woke.message}`);
      if (!this.port.running) state("the source workspace is asleep and could not be woken");
    }
    const claude = await this.lookForLogin();
    if (!(await this.lookForChatgpt())) {
      state("the source workspace has no ChatGPT sign-in of its own to lend: open its terminal and run codex-login");
    }
    const staged = await this.port.exec(["sh", "-c", BORROW_EXPORT_SCRIPT], {});
    try {
      if (staged.exitCode !== 0) throw new SandboxPortError("sandbox_error", `staging the login exited ${staged.exitCode}`);
      const made = await this.port.exec(["sm", "openai-borrow", "export", "--source", id, OPENAI_EXPORT_DIR], {});
      if (made.exitCode !== 0) throw new SandboxPortError("sandbox_error", `making the borrowed sign-in exited ${made.exitCode}`);
      const withSetup = setup && (await this.stageSetup());
      return {
        handle: await this.port.backup(LOGIN_EXPORT_DIR, "login-copy"),
        temporary: true,
        claude,
        chatgpt: true,
        ...(withSetup ? { setup: "staged" as const } : {}),
      };
    } finally {
      await this.port.exec(["rm", "-rf", LOGIN_EXPORT_DIR], {}).catch(() => undefined);
    }
  }

  /** Waits until no copy's refresh is under way (M4-009b). */
  private async borrowIdle(): Promise<void> {
    await this.borrowTail.catch(() => undefined);
  }

  /**
   * A copy's ChatGPT refresh (M4-009b, borrow.ts), one at a time: the hub checks that `copy` may
   * borrow this workspace's session (each time); a cached answer with at least BORROW_MIN_LEFT_MS
   * left is lent again; otherwise this workspace (woken through the hub if asleep) reads its real
   * refresh token from its container, refreshes against OpenAI with the copy's request, and on 200
   * writes the rotated tokens back into its own `auth.json` before it answers. What goes back has
   * the placeholder for the refresh token; an error answer has every token-like field removed.
   * Nothing here is logged or stored, and it does not count as activity.
   */
  borrowRefresh(req: unknown): Promise<BorrowRefreshResponse> {
    const run = this.borrowTail.then(() => this.borrowOnce(req));
    this.borrowTail = run.catch(() => undefined);
    return run.catch(() => refusal(500, "the borrowed refresh failed"));
  }

  private async borrowOnce(req: unknown): Promise<BorrowRefreshResponse> {
    const self = this.borrowing?.self;
    const id = self === undefined ? null : workspaceIdOf(self);
    if (!this.borrowing || self === undefined || id === null) return refusal(503, "this workspace cannot lend its ChatGPT sign-in");
    const o = typeof req === "object" && req !== null ? (req as Record<string, unknown>) : {};
    const { copy, body, contentType } = o;
    const copyMatch = typeof copy === "string" ? OBJECT_NAME.exec(copy) : null;
    const own = OBJECT_NAME.exec(self);
    if (!copyMatch || !own || copyMatch[1] !== own[1] || copy === self) return refusal(400, "not a copy of this workspace");
    if (typeof body !== "string" || body.length > BORROW_BODY_LIMIT || typeof contentType !== "string" || contentType.length > 256) {
      return refusal(400, "not a refresh request");
    }
    const fields = readTokenBody(body, contentType);
    const stand = placeholderOf(id);
    if (fields?.["grant_type"] !== "refresh_token" || fields["refresh_token"] !== stand) {
      return refusal(400, "not a refresh of the sign-in this workspace lends");
    }
    // Who may borrow, checked at every refresh: the copy's owner is this workspace's.
    const allowed = await this.borrowing.check(copy as string, false);
    if (!allowed.ok) return refusal(allowed.status, allowed.message);
    const now = this.now();
    const cached = this.borrowCache;
    if (cached && cached.expiresAt - now >= BORROW_MIN_LEFT_MS) return lend(cached.answer, cached.expiresAt, now);
    if (!this.port.running) {
      const woke = await this.borrowing.check(copy as string, true);
      if (!woke.ok) return refusal(woke.status, woke.message);
      if (!this.port.running) return refusal(503, "the workspace this one borrows its sign-in from is not running");
    }
    const read = await this.port.exec(["sm", "openai-borrow", "token"], {});
    const real = read.exitCode === 0 ? read.stdout.trim() : "";
    if (real === "" || real.startsWith(BORROW_PREFIX)) {
      return refusal(409, "the workspace this one borrows from has no ChatGPT sign-in of its own: run codex-login there");
    }
    const upstreamBody = withRefreshToken(body, contentType, real);
    if (upstreamBody === null) return refusal(400, "not a refresh request");
    let status: number;
    let text: string;
    let answerType: string;
    try {
      const response = await this.borrowing.fetch(
        new Request(`https://${OPENAI_TOKEN_HOST}${OPENAI_TOKEN_PATH}`, {
          method: "POST",
          headers: { "content-type": contentType, accept: "application/json" },
          body: upstreamBody,
          redirect: "manual",
        }),
      );
      status = response.status;
      answerType = response.headers.get("content-type") ?? "application/json";
      text = await response.text();
    } catch {
      return refusal(502, "OpenAI's token endpoint did not answer");
    }
    let answer: Record<string, unknown> | null = null;
    try {
      const v: unknown = JSON.parse(text);
      if (typeof v === "object" && v !== null && !Array.isArray(v)) answer = v as Record<string, unknown>;
    } catch {
      answer = null;
    }
    if (status !== 200) {
      // OpenAI's own refusal, for the agent to act on, with nothing token-like in it.
      const safe = answer === null ? { error: "upstream_error" } : stripTokens(answer, real);
      return { status, body: JSON.stringify(safe), contentType: answerType.includes("json") ? answerType : "application/json" };
    }
    if (answer === null || typeof answer["access_token"] !== "string") {
      return refusal(502, "OpenAI's refresh answer was not readable");
    }
    // The rotated tokens go into this workspace's own auth.json before anyone gets them.
    const stored = await this.port.exec(["sm", "openai-borrow", "store"], { env: { SM_OPENAI_REFRESH: text } });
    if (stored.exitCode !== 0) return refusal(500, "the source workspace could not save its refreshed sign-in");
    const lent: Record<string, unknown> = { ...answer, refresh_token: stand };
    const expiresAt = answerExpiry(answer, now);
    this.borrowCache = expiresAt === null ? undefined : { answer: lent, expiresAt };
    return lend(lent, expiresAt, now);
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
      const borrowing = (await this.load()).borrow;
      if (borrowing && BORROWER_REFUSED_PROGRAMS.has(spec.program)) {
        // A second sign-in in a copy would be another session the source's refresher mixes up.
        bad(`this workspace borrows its ChatGPT sign-in from workspace ${workspaceIdOf(borrowing.source) ?? "?"}: sign in there instead`);
      }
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
