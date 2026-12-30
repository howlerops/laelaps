// Workspace Durable Object (plan §4.3): the one TypeScript exception. One DO per cloud workspace.
// Exposed two ways: JS RPC methods (Rust hub binds the namespace) and `POST /rpc/<method>` with a
// JSON body (same request/response types, see types.ts).

import { DurableObject, WorkerEntrypoint } from "cloudflare:workers";
import type { DirectoryBackupGatewayBinding } from "@cloudflare/sandbox";
import { askBorrow } from "./borrow";
import { WorkspaceCore } from "./core";
import { FakeSandbox } from "./fake";
import { askForFresh, askForPush, FreshTokens, handleEgress, readStoreSecret, type EgressProps } from "./outbound";
import type { SandboxPort } from "./port";
import { CloudflareSandbox } from "./sandbox";
import { pumpTerminal } from "./terminal";
import {
  KEEP_CHECK_MS,
  RPC_METHODS,
  type BackupRequest,
  type BackupResponse,
  type ErrorCode,
  type ExecRequest,
  type ExecResponse,
  type ForgetRequest,
  type ForgetResponse,
  type PreviewRequest,
  type PreviewResponse,
  type Result,
  type RestoreBackupRequest,
  type DeleteBackupRequest,
  type DeleteBackupResponse,
  type RestoreBackupResponse,
  type RestoreRequest,
  type RestoreResponse,
  type RpcMethod,
  type SnapshotRequest,
  type SnapshotResponse,
  type StartRequest,
  type StartResponse,
  type StatusRequest,
  type StatusResponse,
  type StopRequest,
  type StopResponse,
  type TouchRequest,
  type TouchResponse,
  type WakeRequest,
  type WakeResponse,
  type ExportLoginRequest,
  type ExportFilesResponse,
  type ExportLoginResponse,
  type LoginStatusRequest,
  type LoginStatusResponse,
  type BackupHandle,
  type BorrowRefreshRequest,
  type BorrowRefreshResponse,
} from "./types";

/** The fakes' shared "R2 bucket" (DEV_FAKE_SANDBOX): one per isolate, as the real bucket is one per Worker. */
const FAKE_BUCKET = new Map<string, BackupHandle>();

// The package's R2 gateway must be exported from the Worker entry so `ctx.exports` can find it.
export { DirectoryBackupGateway } from "@cloudflare/sandbox";
export * from "./types";

/** Fresh GitHub App tokens (M6-001b), in this isolate's memory only. */
const freshTokens = new FreshTokens();

/**
 * The outbound handler (M4-004): every HTTP and HTTPS request a sandbox makes, but those to
 * hub.internal and the backup gateway, comes here with its workspace's allowlist and credential
 * rules in `props` (see outbound.ts). Secrets Store secrets are read through this Worker's
 * bindings named `SS_<secret name, - as _>` (wrangler `secrets_store_secrets`), one per secret.
 * GitHub App tokens are refreshed through the `A2A` service binding (M6-001b), which the sandbox
 * cannot reach: it sees only hub.internal, and the hub forwards no `/internal` path.
 */
export class Egress extends WorkerEntrypoint<Env, EgressProps> {
  override fetch(request: Request): Promise<Response> {
    return handleEgress(request, this.ctx.props, {
      fetch: (req) => fetch(req, { redirect: "manual" }),
      secret: (name) => readStoreSecret(this.env, name),
      log: (entry) => console.warn(JSON.stringify(entry)),
      refresh: (grant) => askForFresh(this.env.A2A, grant),
      fresh: freshTokens,
      pushToken: (grant, repo) => askForPush(this.env.A2A, grant, repo),
      now: Date.now,
      // A borrowing copy's ChatGPT refresh goes to its source's DO (M4-009b): DO to DO, in this Worker.
      borrow: (source, req) => this.env.WORKSPACE.getByName(source).borrowRefresh(req),
      // M4-014e: the push check asks this workspace's DO what a pushed commit holds.
      instructionTree: (sha) => this.env.WORKSPACE.getByName(this.ctx.props.workspace).instructionTree(sha),
    });
  }
}

export interface Env {
  WORKSPACE: DurableObjectNamespace<WorkspaceDO>;
  BACKUPS: R2Bucket;
  BACKUP_PREFIX?: string;
  /** Dev var: "1" selects FakeSandbox instead of the real container. */
  DEV_FAKE_SANDBOX?: string;
  /**
   * Secret bearer token for the public `/w/<id>/...` HTTP entry. Unset means the entry is closed
   * (404 to every request) unless DEV_FAKE_SANDBOX is "1". The hub never uses this entry: it binds
   * the Durable Object namespace directly.
   */
  HTTP_TOKEN?: string;
  /** The hub Worker (service binding). Sandboxes reach it as http://hub.internal (M1A-016). */
  HUB?: Fetcher;
  /**
   * The hub's A2A Worker (service binding, M6-001b): the outbound handler asks it for fresh
   * GitHub App tokens. Never routed to the sandbox. Unset: tokens last until they expire.
   */
  A2A?: Fetcher;
}

/**
 * Whether a request may use the Worker's public HTTP entry. Local dev and tests (FakeSandbox, no
 * real containers) are open; anything else needs `Authorization: Bearer <HTTP_TOKEN>`, and with
 * no HTTP_TOKEN set nothing gets in. Compared in constant time.
 */
export function authorized(request: Request, env: Pick<Env, "DEV_FAKE_SANDBOX" | "HTTP_TOKEN">): boolean {
  if (env.DEV_FAKE_SANDBOX === "1") return true;
  const want = env.HTTP_TOKEN ?? "";
  if (want.length < 32) return false;
  const got = /^Bearer (\S+)$/.exec(request.headers.get("authorization") ?? "")?.[1] ?? "";
  const enc = new TextEncoder();
  const a = enc.encode(got);
  const b = enc.encode(want);
  if (a.byteLength !== b.byteLength) return false;
  return crypto.subtle.timingSafeEqual(a, b);
}

const STATUS: Record<ErrorCode, number> = {
  invalid_argument: 400,
  not_found: 404,
  invalid_state: 409,
  sandbox_error: 502,
  internal: 500,
};

function json(body: unknown, status: number): Response {
  return Response.json(body, { status });
}

function fail(code: ErrorCode, message: string): Response {
  return json({ ok: false, error: { code, message } }, STATUS[code]);
}

export class WorkspaceDO extends DurableObject<Env> {
  /** Exposed for tests (runInDurableObject) to inspect the FakeSandbox. */
  readonly port: SandboxPort;
  readonly core: WorkspaceCore;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.port = this.makePort();
    this.core = new WorkspaceCore(
      this.port,
      {
        get: <T>(k: string) => ctx.storage.get<T>(k),
        put: <T>(k: string, v: T) => ctx.storage.put(k, v),
      },
      Date.now,
      // While a container runs the alarm comes at least every KEEP_CHECK_MS, so this DO runs again
      // soon after a deploy restarts it and sets the container's inactivity timeout (Dec 29).
      { setAlarm: (at: number) => ctx.storage.setAlarm(this.port.running ? Math.min(at, Date.now() + KEEP_CHECK_MS) : at) },
      {
        // This DO's name (`<org>:<workspace>`, as the hub names it) and the way to ask another
        // workspace's DO in this Worker for its login (M4-008c). Only a backup handle comes back.
        self: ctx.id.name,
        exportFrom: (name: string, req?: ExportLoginRequest) => env.WORKSPACE.getByName(name).exportLogin(req ?? {}),
        // A fork's files (M4-013a): the source's DO makes backups or names its sleep backups.
        filesFrom: (name: string) => env.WORKSPACE.getByName(name).exportFiles(),
      },
      {
        // Lending this workspace's ChatGPT session to copies (M4-009b): the hub checks each copy
        // (and wakes this workspace) over the A2A binding; refreshes go to OpenAI from here.
        self: ctx.id.name,
        check: (copy: string, wake: boolean) => askBorrow(env.A2A, ctx.id.name, copy, wake),
        fetch: (request: Request) => fetch(request, { redirect: "manual" }),
      },
    );
    // A DO restarted (by a deploy, say) has no inactivity timeout for the container it finds
    // running, and Cloudflare would stop that container shortly with no sleep backup (Dec 29).
    if (this.port.running) void ctx.blockConcurrencyWhile(() => this.core.resumed());
  }

  private makePort(): SandboxPort {
    if (this.env.DEV_FAKE_SANDBOX === "1") return new FakeSandbox(FAKE_BUCKET);
    const container = this.ctx.container;
    if (!container) throw new Error("no container configured for WorkspaceDO (wrangler `containers`)");
    // ctx.exports.DirectoryBackupGateway is the loopback service of the class re-exported above;
    // its generated type is not in the global Exports interface, so narrow it here.
    const gateway = (this.ctx.exports as unknown as { DirectoryBackupGateway: DirectoryBackupGatewayBinding })
      .DirectoryBackupGateway;
    return new CloudflareSandbox({
      container,
      gateway,
      backupBinding: "BACKUPS",
      backupPrefix: this.env.BACKUP_PREFIX ?? "backups/",
      ...(this.env.HUB ? { hub: this.env.HUB } : {}),
      // The `Egress` entrypoint above, through its loopback binding (not in the generated types).
      egress: (props: EgressProps) =>
        (this.ctx.exports as unknown as { Egress: (o: { props: EgressProps }) => Fetcher }).Egress({ props }),
      workspace: this.ctx.id.name ?? this.ctx.id.toString(),
    });
  }

  // ---- JS RPC surface ----------------------------------------------------------------------
  // Inputs are validated at runtime (they come from another Worker), hence the core takes unknown.

  start(req: StartRequest): Promise<Result<StartResponse>> {
    return this.core.start(req);
  }
  stop(req?: StopRequest): Promise<Result<StopResponse>> {
    return this.core.stop(req);
  }
  /** Dec 30: the workspace is deleted, with its backups. */
  forget(req?: ForgetRequest): Promise<Result<ForgetResponse>> {
    return this.core.forget(req);
  }
  status(req?: StatusRequest): Promise<Result<StatusResponse>> {
    return this.core.status(req);
  }
  snapshot(req?: SnapshotRequest): Promise<Result<SnapshotResponse>> {
    return this.core.snapshot(req);
  }
  restore(req: RestoreRequest): Promise<Result<RestoreResponse>> {
    return this.core.restore(req);
  }
  backup(req: BackupRequest): Promise<Result<BackupResponse>> {
    return this.core.backup(req);
  }
  restoreBackup(req: RestoreBackupRequest): Promise<Result<RestoreBackupResponse>> {
    return this.core.restoreBackup(req);
  }
  deleteBackup(req: DeleteBackupRequest): Promise<Result<DeleteBackupResponse>> {
    return this.core.deleteBackup(req);
  }
  exec(req: ExecRequest): Promise<Result<ExecResponse>> {
    return this.core.exec(req);
  }
  preview(req: PreviewRequest): Promise<Result<PreviewResponse>> {
    return this.core.preview(req);
  }
  touch(req?: TouchRequest): Promise<Result<TouchResponse>> {
    return this.core.touch(req);
  }
  wake(req?: WakeRequest): Promise<Result<WakeResponse>> {
    return this.core.wake(req);
  }
  loginStatus(req?: LoginStatusRequest): Promise<Result<LoginStatusResponse>> {
    return this.core.loginStatus(req);
  }
  exportLogin(req?: ExportLoginRequest): Promise<Result<ExportLoginResponse>> {
    return this.core.exportLogin(req);
  }
  /**
   * A fork's copy of this workspace's files (M4-013a): only another workspace's DO of this Worker
   * calls it, DO to DO. Not on the HTTP surface.
   */
  exportFiles(): Promise<Result<ExportFilesResponse>> {
    return this.core.exportFiles();
  }
  /**
   * A borrowing copy's ChatGPT refresh (M4-009b): only this Worker's outbound handler calls it,
   * DO to DO. Not on the HTTP surface.
   */
  borrowRefresh(req: BorrowRefreshRequest): Promise<BorrowRefreshResponse> {
    return this.core.borrowRefresh(req);
  }
  /** The push check's look at a pushed commit (M4-014e): only the outbound handler calls it. */
  instructionTree(sha: string): Promise<string> {
    return this.core.instructionTree(sha);
  }

  /** Sleep: the core backs up and stops an idle workspace (plan §4.3). */
  override async alarm(): Promise<void> {
    await this.core.onAlarm();
  }

  // ---- HTTP surface ------------------------------------------------------------------------

  override async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);

    const rpc = /^\/rpc\/([A-Za-z]+)$/.exec(url.pathname);
    if (rpc) {
      const method = rpc[1] as string;
      if (!(RPC_METHODS as readonly string[]).includes(method)) {
        return fail("not_found", `unknown method ${method}`);
      }
      if (request.method !== "POST") return fail("invalid_argument", "use POST");
      const text = await request.text();
      let body: unknown = {};
      if (text.trim() !== "") {
        try {
          body = JSON.parse(text);
        } catch {
          return fail("invalid_argument", "body is not valid JSON");
        }
      }
      const result = await this.dispatch(method as RpcMethod, body);
      return json(result, result.ok ? 200 : STATUS[result.error.code]);
    }

    // The workspace terminal (M4-008b, terminal.ts): only the hub's A2A Worker reaches it, through
    // the namespace binding, after it checked the caller is the workspace's owner.
    if (url.pathname === "/terminal") {
      if (request.method !== "GET" || (request.headers.get("upgrade") ?? "").toLowerCase() !== "websocket") {
        return fail("invalid_argument", "expected a GET with Upgrade: websocket");
      }
      const opened = await this.core.openTerminal(url.searchParams);
      if (!opened.ok) return json(opened, STATUS[opened.error.code]);
      const pair = new WebSocketPair();
      const [client, server] = Object.values(pair) as [WebSocket, WebSocket];
      server.accept();
      // When the program ends, look for the token file again (setup-token or forget-token).
      this.ctx.waitUntil(
        pumpTerminal(opened.value, server, () => this.core.keepAwake()).then(() => this.core.refreshLogin()),
      );
      return new Response(null, { status: 101, webSocket: client });
    }

    const prev = /^\/preview\/(\d+)(\/.*)?$/.exec(url.pathname);
    if (prev) {
      const port = Number(prev[1]);
      if (port < 1 || port > 65535) return fail("invalid_argument", "bad port");
      const target = new URL(request.url);
      target.pathname = prev[2] ?? "/";
      return this.core.proxyPreview(port, new Request(target, request));
    }

    return fail("not_found", "no such route");
  }

  private dispatch(method: RpcMethod, body: unknown): Promise<Result<unknown>> {
    switch (method) {
      case "start":
        return this.core.start(body);
      case "stop":
        return this.core.stop(body);
      case "forget":
        return this.core.forget(body);
      case "status":
        return this.core.status(body);
      case "snapshot":
        return this.core.snapshot(body);
      case "restore":
        return this.core.restore(body);
      case "backup":
        return this.core.backup(body);
      case "restoreBackup":
        return this.core.restoreBackup(body);
      case "deleteBackup":
        return this.core.deleteBackup(body);
      case "exec":
        return this.core.exec(body);
      case "preview":
        return this.core.preview(body);
      case "touch":
        return this.core.touch(body);
      case "wake":
        return this.core.wake(body);
      case "loginStatus":
        return this.core.loginStatus(body);
      case "exportLogin":
        return this.core.exportLogin(body);
    }
  }
}

// Worker entry, for `wrangler dev` and the preview spike: POST /w/<workspaceId>/rpc/<method>
// reaches that workspace's DO. The Rust hub binds the DO namespace directly and does not use this,
// so production turns workers.dev off and leaves HTTP_TOKEN unset (closed); see authorized().
export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    if (!authorized(request, env)) return fail("not_found", "no such route");
    const url = new URL(request.url);
    // A name may be `org:workspace`, as the hub names them, so a full copy (forkFrom) can be tried.
    const m = /^\/w\/([A-Za-z0-9_.-]{1,128}(?::[A-Za-z0-9_.-]{1,128})?)(\/.*)$/.exec(url.pathname);
    if (!m) return fail("not_found", "use /w/<workspaceId>/rpc/<method>");
    const stub = env.WORKSPACE.getByName(m[1] as string);
    url.pathname = m[2] as string;
    return stub.fetch(new Request(url, request));
  },
} satisfies ExportedHandler<Env>;
