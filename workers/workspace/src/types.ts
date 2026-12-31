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
  "forget",
  "status",
  "snapshot",
  "restore",
  "backup",
  "restoreBackup",
  "deleteBackup",
  "exec",
  "preview",
  "touch",
  "wake",
  "loginStatus",
  "exportLogin",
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

/**
 * The harness user's kept tools folder (M4-012a): what an agent or the person installs for
 * themselves outside the project (`npm i -g`, `bun add -g`, `cargo install`, a binary dropped in
 * `~/.local/bin`) goes here, and it is in SLEEP_DIRS, so it comes back after sleep and wake like
 * the project files. Its `bin/` is first on the harness user's PATH (HARNESS_PATH), never on the
 * runner's. The image ships nothing in it. It holds no credential by design, but it is the
 * person's own disk like /workspace: never in a checkpoint and never in a copied setup.
 */
export const HARNESS_KEPT_TOOLS_DIR = "/home/harness/.local";

/**
 * Sleep / wake (plan §4.3, M0-011). After `sleepAfterMs` with no activity the DO backs up these
 * directories, then stops the container. `wake` starts it again, restores them, and only then
 * lets the runner go on (it waits for WAKE_MARKER), so its tunnel resumes with the resume token
 * it went to sleep with. Activity: every RPC but `status`, and `touch`, which the hub sends while
 * a turn runs.
 */
export const SLEEP_DIRS: readonly string[] = [
  "/workspace",
  "/home/runner/.sm",
  "/home/harness/.claude",
  "/home/harness/.codex",
  "/home/harness/.omp",
  "/home/harness/.teumi",
  "/home/harness/.config/teumi",
  "/home/harness/.config/laelaps/claude-driven",
  // Not HARNESS_KEPT_TOOLS_DIR for now: on Dec 28 a wake that restored it stopped the container
  // right after (sandbox-spike image-check on 2026.12.27-2fe098926605), while the same check
  // without it passed. It comes back once a wake with it passes there.
];

/**
 * The harness user's PATH: the kept tools' `bin/` first, then the image's own
 * (images/workspace/Dockerfile `ENV PATH`; the runner's `harness::HARNESS_PATH` is the same).
 */
export const HARNESS_PATH = `${HARNESS_KEPT_TOOLS_DIR}/bin:/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`;
/**
 * Where installers put things for the harness user, so they land in the kept tools folder:
 * npm's global prefix, Bun's global installs (its cache stays out, in ~/.cache), and
 * `cargo install`'s root. CARGO_HOME (registry and git caches) is the harness user's own, which it
 * can write (the image's /opt/cargo is read-only to it); it is not kept.
 */
export const HARNESS_TOOLS_ENV: Readonly<Record<string, string>> = {
  NPM_CONFIG_PREFIX: HARNESS_KEPT_TOOLS_DIR,
  BUN_INSTALL: HARNESS_KEPT_TOOLS_DIR,
  BUN_INSTALL_CACHE_DIR: "/home/harness/.cache/bun",
  CARGO_INSTALL_ROOT: HARNESS_KEPT_TOOLS_DIR,
  CARGO_HOME: "/home/harness/.cargo",
};

/**
 * Where the other agents keep their state, their ChatGPT sign-in made in the workspace terminal
 * included (M4-009a, docs/ops/agents-in-workspaces.md): Codex's CODEX_HOME (`auth.json`), omp's
 * `~/.omp` (`agent/agent.db`), Teumi's `~/.teumi` (`auth/openai.json`) and `~/.config/teumi`
 * (its `env` file and config). All are in SLEEP_DIRS, so a sign-in survives sleep and wake in this
 * same workspace. None is ever in a checkpoint (those back up /workspace alone). A copied login
 * (`login_from`) never carries these dirs: since M4-009b a copy borrows the source's ChatGPT
 * session through files the source makes without its real refresh token (CODEX_AUTH_FILE).
 */
export const HARNESS_AGENT_DIRS: readonly string[] = [
  "/home/harness/.codex",
  "/home/harness/.omp",
  "/home/harness/.teumi",
  "/home/harness/.config/teumi",
];
/**
 * The Claude Code config dir of the `claude` agent the runner drives (M1A-017a; the runner's
 * `harness::DRIVEN_CLAUDE_CONFIG_DIR`): its sessions, so a task's conversation survives sleep and
 * wake. That agent runs on the workspace's model key at the edge, never on a sign-in, so the dir
 * holds no credential. It is in SLEEP_DIRS only: never in a checkpoint (those back up /workspace
 * alone) and never in a copied login (`login_from` moves the Claude token file alone).
 */
export const HARNESS_DRIVEN_CLAUDE_DIR = "/home/harness/.config/laelaps/claude-driven";
/** Codex's home for the `harness` user (CODEX_HOME). */
export const HARNESS_CODEX_HOME = "/home/harness/.codex";

/**
 * Run before a sleep backup: makes each of SLEEP_DIRS that an older image lacks (a backup of a
 * missing directory fails, and the workspace would never sleep). The harness user's directories
 * are made as harness, 0700, so the agent that signs in there later can write them; ones that
 * exist are left as they are.
 */
export const SLEEP_PREPARE_SCRIPT = [
  "mkdir -p /workspace /home/runner/.sm",
  `for d in /home/harness/.claude /home/harness/.config ${HARNESS_AGENT_DIRS.join(" ")} /home/harness/.config/laelaps ${HARNESS_DRIVEN_CLAUDE_DIR} ${HARNESS_KEPT_TOOLS_DIR}; do [ -d "$d" ] || install -d -o harness -g harness -m 0700 "$d"; done`,
].join("; ");

/**
 * Claude Code's config directory for the `harness` user (M4-008b, docs/ops/harness-login.md):
 * its settings, sessions and, once the person signs in with their own Claude account in the
 * workspace's terminal, `.credentials.json`. It is in SLEEP_DIRS, so a sign-in survives sleep
 * and wake like the rest of the workspace's disk; that backup is restored into this same
 * workspace only. Turn checkpoints (M1A-012) back up /workspace alone, so it is never in one.
 * Nothing in Laelaps reads this directory: the terminal only starts Claude Code's own login.
 */
export const HARNESS_CLAUDE_DIR = "/home/harness/.claude";
/**
 * The owner's long-lived Claude Code token (M4-008c, docs/ops/harness-login.md): written by
 * `sm claude-setup-token` (the terminal's `setup-token` program) in the owner's signed-in
 * workspace, mode 0600, and read by the runner's `claude-code` harness when it starts `claude`.
 * A new workspace made with `login_from` gets a copy of this one file, and nothing else of the
 * config dir: the copy moves from the source's container or sleep backup into the new container
 * through this Worker's R2 bucket (DirectoryBackup), never through the hub. The runner names the
 * same path (`claude_code::TOKEN_FILE` under `claude_code::CONFIG_DIR`).
 */
export const HARNESS_TOKEN_FILE = "/home/harness/.claude/laelaps/oauth-token";
/**
 * Codex's sign-in file for the `harness` user (M4-009b, docs/ops/agents-in-workspaces.md): the one
 * ChatGPT session a copy made with `login_from` borrows. The source keeps the only real refresh
 * token; a copy's Codex, oh-my-pi and Teumi get the session with the refresh token replaced by
 * `BORROW_PREFIX` and the source's workspace id (the runner's `sm openai-borrow export`), and
 * their refreshes go to the source's DO through the copy's outbound handler.
 */
export const CODEX_AUTH_FILE = "/home/harness/.codex/auth.json";
/** What a copy's placeholder refresh token starts with (the runner's `PLACEHOLDER_PREFIX`). */
export const BORROW_PREFIX = "laelaps-borrowed:";
/** OpenAI's token endpoint, where every ChatGPT refresh goes (codex-rs `REFRESH_TOKEN_URL`). */
export const OPENAI_TOKEN_HOST = "auth.openai.com";
export const OPENAI_TOKEN_PATH = "/oauth/token";
/** A source hands a copy its cached access token only while this much of it is left. */
export const BORROW_MIN_LEFT_MS = 10 * 60_000;
/** The largest refresh request body the source takes from a copy. */
export const BORROW_BODY_LIMIT = 16 * 1024;
/** Where a source stages its token for a copy (root-owned, 0700, removed right after the backup). */
export const LOGIN_EXPORT_DIR = "/run/laelaps-login-export";
/** Where a new workspace unpacks a copied login before it moves the token into place (removed after). */
export const LOGIN_IMPORT_DIR = "/run/laelaps-login-import";
/**
 * Copy my setup (M4-008d, docs/ops/harness-login.md): where a source stages its settings files
 * for a copy, inside its login export (`sm setup-copy export`, filtered by the runner's
 * allowlist, never a credential). On the copy, `sm setup-copy import` installs them from the
 * restored export for harness, filtering again, before the login's import script deletes it.
 */
export const SETUP_EXPORT_DIR = `${LOGIN_EXPORT_DIR}/setup`;
/** The restored setup files on the copy (inside the login import dir, removed with it). */
export const SETUP_IMPORT_DIR = `${LOGIN_IMPORT_DIR}/setup`;
/** A Workspace DO's name: `<org id>:<workspace id>` (the hub's `workspace_object`). */
export const OBJECT_NAME = /^([A-Za-z0-9_.-]{1,128}):[A-Za-z0-9_.-]{1,128}$/;

/** In the runner's home (not writable by the harness user), created by the DO after a wake's restores. */
export const WAKE_MARKER = "/home/runner/.sm-woke";
export const WAKE_MARKER_ENV = "SM_WAKE_MARKER";
export const DEFAULT_SLEEP_AFTER_MS = 10 * 60_000;
export const MIN_SLEEP_AFTER_MS = 5_000;
export const MAX_SLEEP_AFTER_MS = 24 * 3_600_000;
/** How long the DO waits before trying a failed sleep again. */
export const SLEEP_RETRY_MS = 60_000;

/**
 * How long Cloudflare keeps a container up after its Durable Object goes quiet
 * (`ctx.container.setInactivityTimeout`, Dec 29). Without it the container stops shortly after
 * the DO does, before the sleep alarm can back anything up; the DO's own alarm, not this
 * timeout, is what puts a workspace to sleep. The runtime takes at most 6 hours.
 */
export const KEEP_MAX_MS = 6 * 3_600_000;
/** Past the sleep time, how long the container stays up for a late or retried sleep alarm. */
export const KEEP_MARGIN_MS = 15 * 60_000;
/**
 * While a container runs, the DO's alarm comes at least this often. A deploy restarts the DO,
 * which then has no inactivity timeout until it runs again; the alarm makes it run again soon and
 * set the timeout, so a deploy does not stop the awake workspaces (Dec 29).
 */
export const KEEP_CHECK_MS = 30_000;

/** The inactivity timeout for a workspace that sleeps after `sleepAfterMs` (0: never). */
export function keepFor(sleepAfterMs: number | undefined): number {
  if (!sleepAfterMs) return KEEP_MAX_MS;
  return Math.min(KEEP_MAX_MS, sleepAfterMs + KEEP_MARGIN_MS);
}

/**
 * Where the sleep records what was running (Dec 29), in the runner's state folder, which the
 * sleep backs up: the runner reads it once after the wake and tells each thread what stopped
 * (crates/runner/src/wake_note.rs, SLEEP_RECORD).
 */
export const SLEEP_RECORD_PATH = "/home/runner/.sm/sleep-programs";
/**
 * Run before a sleep backup (Dec 29): the harness user's program names (`/proc/<pid>/comm`, never
 * a command line, which can hold a key) and the TCP ports it listens on, one `program <name>` or
 * `port <n>` a line, the agents and shells left out. Owned by the runner, 0600. Best effort.
 */
export const SLEEP_RECORD_SCRIPT = [
  'u=$(id -u harness 2>/dev/null) || exit 0',
  `f=${SLEEP_RECORD_PATH}`,
  't="$f.tmp"',
  '{',
  'for p in /proc/[0-9]*; do [ "$(stat -c %u "$p" 2>/dev/null)" = "$u" ] || continue; n=$(cat "$p/comm" 2>/dev/null) || continue; case "$n" in teumi|claude|codex|omp|sh|bash|dash|sleep|sudo|sm) continue ;; esac; echo "program $n"; done | sort -u',
  `for h in $(awk -v u="$u" 'FNR > 1 && $4 == "0A" && $8 == u { split($2, a, ":"); print a[2] }' /proc/net/tcp /proc/net/tcp6 2>/dev/null | sort -u); do printf 'port %d\\n' "0x$h"; done`,
  '} > "$t" && chown runner:runner "$t" && chmod 600 "$t" && mv "$t" "$f"',
].join("\n");
/** Run after a wake from older backups (a container that stopped on its own): its record is old. */
export const SLEEP_RECORD_DROP = ["rm", "-f", SLEEP_RECORD_PATH];

/**
 * Run on a wake after the restores (Dec 27): whatever a restore left owned by another user goes
 * back to its user, so the runner reads its state and the agent its own (a Teumi that cannot
 * read /home/harness/.config/teumi never starts, and the message for it waited with no answer).
 * Prints how many entries it gave back; changes nothing where every owner is right already.
 */
export const WAKE_OWNERS_SCRIPT = [
  "n=0",
  'fix() { u="$1"; shift; for d in "$@"; do [ -e "$d" ] || continue; c=$(find "$d" ! -user "$u" | wc -l); [ "$c" -eq 0 ] && continue; find "$d" ! -user "$u" -exec chown -h "$u:$u" {} +; n=$((n + c)); done; }',
  'fix runner /home/runner/.sm',
  `fix harness /workspace ${SLEEP_DIRS.filter((d) => d.startsWith("/home/harness/")).join(" ")} /home/harness/.config/laelaps`,
  'echo "$n"',
].join("; ");

export type SleepEventKind =
  | "backup"
  | "stop"
  | "sleep_failed"
  | "wake_start"
  | "wake_restore"
  | "wake_owners"
  | "wake_ready"
  /**
   * Dec 29: on a wake of a workspace that was given a sign-in (`loginFrom`), what became of it:
   * `kept` (it was there), `copied` (copied again from its source), `missing` (it could not be).
   */
  | "wake_login"
  /** The container had stopped on its own (no sleep, no stop): the DO made it a sleep (Dec 29). */
  | "lost";
export interface SleepEvent {
  event: SleepEventKind;
  at: number;
  dir?: string;
  ms?: number;
  error?: string;
  /** wake_owners: how many restored entries had another owner and were given back. */
  fixed?: number;
  /** wake_login: what became of the copied sign-in. */
  login?: WakeLogin;
}

/** What a wake did with a workspace's copied sign-in (Dec 29). */
export type WakeLogin = "kept" | "copied" | "missing";

/**
 * Dec 29: written into the runner's state when a wake could not bring back the sign-in the
 * workspace was given; the runner then ends a task whose agent cannot start with a plain "sign
 * in again" (crates/runner/src/server/mod.rs `LOGIN_MISSING_FILE`). Removed once one is there.
 */
export const LOGIN_MISSING_FILE = "/home/runner/.sm/login-missing";
export const LOGIN_MISSING_SET_SCRIPT = `install -o runner -g runner -m 0600 /dev/null ${LOGIN_MISSING_FILE}`;
export const LOGIN_MISSING_CLEAR_SCRIPT = `rm -f ${LOGIN_MISSING_FILE}`;

/**
 * One credential the outbound handler injects (M4-004): for HTTPS requests from the sandbox to
 * `host` whose path matches one of `paths`, the handler sets `header` to `format` with the value
 * in it. The hub resolves the binding at each start and wake and sends it here; the DO passes it
 * to the outbound handler's props (runtime memory, never visible to the container) and never
 * stores, logs or returns it. After an eviction the rules are gone with the container's
 * intercepts: the next start or wake brings them again.
 */
export interface CredentialRule {
  /** The binding's id in the hub, for logs. */
  id: string;
  /** Lowercase hostname, e.g. `api.github.com`. */
  host: string;
  /**
   * Path prefixes: `/a/b/*` matches `/a/b` and everything under `/a/b/`; `/*` matches every
   * path; anything else matches that exact path.
   */
  paths: string[];
  /** Lowercase header name, e.g. `authorization` or `x-api-key`. */
  header: string;
  /**
   * The header value with one placeholder: `{}` (the value as is, e.g. `Bearer {}`) or
   * `{basic:USER}` (base64 of `USER:value`, e.g. `Basic {basic:x-access-token}` for git).
   */
  format: string;
  /** An org credential the hub decrypted. Exactly one of `value` and `secret`. */
  value?: string;
  /**
   * The name of a Secrets Store secret, read by the outbound handler through the Workspace
   * Worker's binding `SS_<name with - as _>` (see `storeBinding` in outbound.ts).
   */
  secret?: string;
  /**
   * When `value` stops working (ms since the epoch): set on a GitHub App installation token
   * (M6-001b). The outbound handler asks the hub for a fresh one before then, with the start's
   * `credentialRefresh`, and never injects it after.
   */
  expiresMs?: number;
}

/**
 * What lets the outbound handler ask the hub for fresh GitHub App tokens (M6-001b,
 * `POST /internal/workspaces/{workspaceId}/credentials/refresh` on the A2A Worker): an HMAC the
 * hub checks against the workspace's sandbox credential of this start or wake. Like the rules,
 * it goes to the outbound handler's props only and is never stored, logged or returned.
 */
export interface RefreshGrant {
  orgId: string;
  workspaceId: string;
  expiresMs: number;
  grant: string;
}

/** Most credential rules one start takes. */
export const CREDENTIAL_LIMIT = 32;
/** Most path prefixes one rule takes. */
export const CREDENTIAL_PATH_LIMIT = 16;

/**
 * The CA the runtime signs intercepted HTTPS with. With the outbound handler on, every HTTPS
 * request goes through it, so the start env points the usual tools at this file (the runner
 * passes its env on to the harness with `sudo -E`).
 */
export const CA_CERT_PATH = "/etc/cloudflare/certs/cloudflare-containers-ca.crt";
export const CA_ENV: Readonly<Record<string, string>> = {
  SSL_CERT_FILE: CA_CERT_PATH,
  NODE_EXTRA_CA_CERTS: CA_CERT_PATH,
  GIT_SSL_CAINFO: CA_CERT_PATH,
  CURL_CA_BUNDLE: CA_CERT_PATH,
  REQUESTS_CA_BUNDLE: CA_CERT_PATH,
};

export interface StartRequest {
  /** Pinned workspace image reference. */
  image: string;
  instance?: InstanceType;
  mode?: StartMode;
  /** Idle time before the workspace sleeps (default 10 min, 5 s to 24 h); 0 never sleeps. */
  sleepAfterMs?: number;
  /**
   * The hostnames the workspace may reach (M4-002): lowercase, at most 64, none added. Stored
   * with the workspace; the container still starts with `enableInternet: false`.
   */
  egress?: string[];
  /**
   * Environment for the container's main process, e.g. SM_HUB_URL, SM_MACHINE_ID and the
   * short-lived SM_MACHINE_CREDENTIAL the hub mints per start. Passed to the container only:
   * never stored, logged or returned.
   */
  env?: Record<string, string>;
  /**
   * Credentials the outbound handler injects (M4-004). Their hosts are allowed out too. Never
   * stored, logged or returned; a start without them injects none.
   */
  credentials?: CredentialRule[];
  /** For GitHub App tokens in `credentials` (M6-001b): how to get fresh ones. Never stored. */
  credentialRefresh?: RefreshGrant;
  /**
   * The DO name of the workspace whose Claude login this one starts with (M4-008c). The hub
   * checked that both are the same person's, in one org. Before the runner can launch a task, the
   * DO asks that workspace's DO for its login (`exportLogin`) and moves the token file into this
   * container. A source without one fails the start (`invalid_state`).
   */
  loginFrom?: string;
  /**
   * With `loginFrom` (M4-009b): the new workspace also borrows that workspace's ChatGPT session
   * (its Codex sign-in), for Codex, oh-my-pi and Teumi. The source must hold one; its Claude token
   * then comes along only if it has one. The source is woken if asleep, since only a running
   * source can make the copy's files without its real refresh token.
   */
  borrowChatgpt?: boolean;
  /**
   * With `loginFrom` (M4-008d): the new workspace also gets the source's settings files (Claude
   * Code's, git's, Codex's, oh-my-pi's and Teumi's, by the runner's allowlist, never a
   * credential). Best effort: a source or image that cannot make the copy starts the workspace
   * without it, and the answer's `setup` says so.
   */
  copySetup?: boolean;
  /**
   * M4-014f: `false` turns the outbound handler's credential check on pushes off for this start
   * (the workspace's creator chose it). Never stored: the hub sends it again at every start and
   * wake. The AGENTS.md check is separate and stays on.
   */
  credentialCheck?: boolean;
  /**
   * The DO name of the workspace this one is a fork of (M4-013a): before the runner starts its
   * work, the DO asks that workspace's DO for its files (`exportFiles`: FORK_DIRS, the project
   * files and the kept tools) and restores them into this container. The hub checked that both
   * are the same person's, in one org. Sign-ins and settings come with `loginFrom` and
   * `copySetup` as usual, never with the files. A source that is stopped fails the start.
   */
  forkFrom?: string;
}
/** What a start with `copySetup` did (M4-008d): counts only, never a path or a file's contents. */
export interface SetupCopied {
  copied: boolean;
  /** Files installed. */
  files?: number;
  /** Files left out by the filter or the limits. */
  skipped?: number;
}
export interface StartResponse {
  state: "running";
  image: string;
  instance: InstanceType;
  /** Only with `copySetup`. */
  setup?: SetupCopied;
  /** Only with `forkFrom`: how many of the source's directories were restored. */
  forked?: { dirs: number };
}

/**
 * Dec 30: the workspace is deleted. `also`: the hub's checkpoint backups of it, deleted with its
 * own sleep backups.
 */
export interface ForgetRequest {
  also?: BackupHandle[];
}
export interface ForgetResponse {
  /** Backups deleted now. */
  deleted: number;
  /** Backups that wait: lent to a copy or fork a moment ago, or a delete that failed. */
  waiting: number;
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
  /** True while the workspace is stopped by sleep and can `wake`. */
  asleep: boolean;
  sleptAt: number | null;
  /** When the workspace sleeps if nothing happens before then (null: stopped or never). */
  idleAt: number | null;
  /** The last sleep and wake steps, oldest first. */
  sleepLog: SleepEvent[];
  /** Dec 30: backups waiting to be deleted (a delete that failed is tried again by the alarm). */
  backupsToDelete: number;
  /** Dec 30: the workspace was deleted (`forget`): it starts, wakes and lends nothing again. */
  deleted: boolean;
}

export type TouchRequest = Record<string, never>;
export interface TouchResponse {
  state: WorkspaceState;
  idleAt: number | null;
}

export interface WakeRequest {
  /** As for start; `runner` (the default) waits for the restores before it reads its state. */
  mode?: StartMode;
  /** As for start: the runner's environment with a fresh credential, never stored. */
  env?: Record<string, string>;
  /** As for start: the credentials to inject, never stored. */
  credentials?: CredentialRule[];
  /** As for start. */
  credentialRefresh?: RefreshGrant;
  /**
   * M4-001h: wake on this image instead of the one it slept on (the org's newer default); the
   * sleep folders are restored onto it. Kept once the wake works.
   */
  image?: string;
  /** As for start (M4-014f). */
  credentialCheck?: boolean;
}
export interface WakeResponse {
  state: "running";
  restored: number;
  /** Dec 29: what became of the workspace's copied sign-in; absent for one that was given none. */
  login?: WakeLogin;
  /** From the wake request to the restores being done. */
  wakeMs: number;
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
  /** As for start: the credentials to inject, never stored. */
  credentials?: CredentialRule[];
  /** As for start. */
  credentialRefresh?: RefreshGrant;
  /** As for start (M4-014f). */
  credentialCheck?: boolean;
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

export type LoginStatusRequest = Record<string, never>;
/**
 * Whether the workspace holds a Claude login a new workspace can copy (M4-008c): the setup token
 * file. Read in the container while it runs; while asleep, as it was when the workspace went to
 * sleep. Never the token.
 */
export interface LoginStatusResponse {
  present: boolean;
  /** Whether it holds a ChatGPT sign-in a new workspace can borrow (M4-009b): its own Codex sign-in, not a borrowed one. */
  chatgpt: boolean;
  /** When it was last looked at (ms), or null if never. */
  checkedAt: number | null;
}

export interface ExportLoginRequest {
  /** Also lend the ChatGPT session (M4-009b): the copy's files, never the real refresh token. */
  chatgpt?: boolean;
  /** With `chatgpt`: the copy's DO name, for the hub's check when the source must be woken. */
  copy?: string;
  /** Also stage the settings files (M4-008d) where the source can: best effort. */
  setup?: boolean;
}
/**
 * A copy of the workspace's login for another workspace of this Worker (M4-008c): a backup handle
 * in the shared R2 bucket, never the token. `temporary`: a backup made for this copy, which the
 * copier deletes once it has restored it; otherwise it is the source's own sleep backup, which
 * the copier must leave alone.
 */
/**
 * What a fork copies from its source (M4-013a): the project files and the kept tools folder, the
 * person's own disk. Never the runner's state (`~/.sm`, the source's threads) and never an
 * agent's or Claude Code's directory (sign-ins move only with `loginFrom`).
 */
export const FORK_DIRS: readonly string[] = ["/workspace"];
/**
 * A fork's copy of the source's files (M4-013a): backup handles in the shared R2 bucket, one per
 * directory of FORK_DIRS the source has. `temporary`: backups made for this fork, which the fork
 * deletes once it has restored them; otherwise they are the source's own sleep backups, which
 * the fork must leave alone.
 */
export interface ExportFilesResponse {
  handles: BackupHandle[];
  temporary: boolean;
}

export interface ExportLoginResponse {
  handle: BackupHandle;
  temporary: boolean;
  /** Whether the handle holds the Claude token (always, without `chatgpt`). */
  claude?: boolean;
  /** Whether it holds the borrowed ChatGPT session's files (under `openai/`). */
  chatgpt?: boolean;
  /**
   * Where the settings files are (M4-008d): `staged`, under `setup/` in a staged export; `claude`,
   * the handle is the source's sleep backup of `~/.claude`, from which a copy takes Claude Code's
   * settings alone (an asleep source cannot stage the others). Absent: none to copy.
   */
  setup?: "staged" | "claude";
}

/**
 * A copy's ChatGPT refresh, sent to its source's DO (M4-009b, `borrowRefresh`): the request body
 * the agent sent to OpenAI's token endpoint, which carries the placeholder, never a real token.
 */
export interface BorrowRefreshRequest {
  /** The copy's DO name. */
  copy: string;
  body: string;
  contentType: string;
}
/** What goes back to the copy's agent: OpenAI's answer with the placeholder for the refresh token. */
export interface BorrowRefreshResponse {
  status: number;
  body: string;
  contentType: string;
}

/** Request/response map, used to type the RPC surface and the HTTP dispatcher. */
export interface RpcMap {
  start: [StartRequest, StartResponse];
  stop: [StopRequest, StopResponse];
  forget: [ForgetRequest, ForgetResponse];
  status: [StatusRequest, StatusResponse];
  snapshot: [SnapshotRequest, SnapshotResponse];
  restore: [RestoreRequest, RestoreResponse];
  backup: [BackupRequest, BackupResponse];
  restoreBackup: [RestoreBackupRequest, RestoreBackupResponse];
  deleteBackup: [DeleteBackupRequest, DeleteBackupResponse];
  exec: [ExecRequest, ExecResponse];
  preview: [PreviewRequest, PreviewResponse];
  touch: [TouchRequest, TouchResponse];
  wake: [WakeRequest, WakeResponse];
  loginStatus: [LoginStatusRequest, LoginStatusResponse];
  exportLogin: [ExportLoginRequest, ExportLoginResponse];
}
