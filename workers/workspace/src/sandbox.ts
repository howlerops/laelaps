// SandboxPort over the real Cloudflare Container (`ctx.container`) and @cloudflare/sandbox 1.0.
// 1.0 has no getSandbox()/Sandbox class: the Durable Object owns the Container and the package
// adds `DirectoryBackup` (R2 backups), `Files` and `S3Mount`. Snapshots and exec are native
// Container methods. Not exercised locally (needs real containers/FUSE): verified on the deployed
// preview environment by later leader-run items.

import { DirectoryBackup, SandboxBackupError, SandboxFileError } from "@cloudflare/sandbox";
import type { DirectoryBackupGatewayBinding, DirectoryBackupRecord } from "@cloudflare/sandbox";
import type { EgressProps, Outbound } from "./outbound";
import {
  SandboxPortError,
  type PortExecResult,
  type PortSnapshot,
  type SandboxPort,
  type StartOpts,
} from "./port";
import type { PortTerminal, TerminalOpts } from "./terminal";
import { CA_ENV, HUB_INTERNAL_HOST, IDLE_ENTRYPOINT, type BackupHandle } from "./types";

export interface CloudflareSandboxDeps {
  container: Container;
  gateway: DirectoryBackupGatewayBinding;
  /** R2 binding name (wrangler.jsonc r2_buckets) and key prefix for DirectoryBackup. */
  backupBinding: string;
  backupPrefix: string;
  /**
   * The hub (service binding `HUB`). When set, every start routes http://hub.internal from the
   * container to it, so the runner can dial the hub with egress off (M1A-016).
   */
  hub?: Fetcher;
  /** How long a start waits for the container to come up or fail (default `START_WAIT_MS`). */
  startWaitMs?: number;
  /**
   * The outbound handler (M4-004): the `Egress` entrypoint with these props
   * (`ctx.exports.Egress({ props })`). A start with `outbound` needs it.
   */
  egress?: (props: EgressProps) => Fetcher;
  /** The workspace's name, for the outbound handler's logs. */
  workspace?: string;
}

/** How long a start waits for the container to report started or failed before it answers. */
export const START_WAIT_MS = 60_000;

const DIGEST = /^sha256:[0-9a-f]{64}$/;
const PINNED = /^registry\.cloudflare\.com\/[a-z0-9][a-z0-9._/-]*@sha256:[0-9a-f]{64}$/;

/**
 * The reference `ctx.container.start({image})` gets for the image a start asks for. The contract
 * (the hub sends one of these; docs/spikes/sandbox-lifecycle.md, "Image references"):
 *
 * - a name from wrangler's `images` map (`workspace`): that digest-pinned image;
 * - `sha256:<64 hex>`, the digest of an image version registered in the hub (M4-001; the hub
 *   resolves the tag): the image-map reference pinned at that digest. The runtime only starts
 *   registry images that were prepared for this Worker's container application, which wrangler
 *   does for the images in the map at deploy, so a registered version must be deployed with the
 *   Worker (scripts/add-image-digests.sh, the WORKSPACE_IMAGE_DIGESTS repo variable);
 * - a full `registry.cloudflare.com/<account>/<repo>@sha256:<64 hex>`: unchanged.
 *
 * Anything else is refused up front (`invalid_argument`): the runtime reports a bad reference
 * only after `start()` has returned.
 */
export function resolveImage(images: Record<string, string>, image: string): string {
  if (Object.hasOwn(images, image)) return images[image] as string;
  if (PINNED.test(image)) return image;
  if (DIGEST.test(image)) {
    const ref = Object.values(images).find((r) => r.endsWith(`@${image}`));
    if (ref) return ref;
    throw new SandboxPortError(
      "invalid_argument",
      `image version ${image} is not deployed with the Workspace Worker (add it to WORKSPACE_IMAGE_DIGESTS and redeploy)`,
    );
  }
  const names = Object.keys(images).join(", ") || "none";
  throw new SandboxPortError(
    "invalid_argument",
    `image ${JSON.stringify(image)} is not a configured image (${names}), a registered image version or a digest-pinned reference`,
  );
}

function toPortError(err: unknown): SandboxPortError {
  if (err instanceof SandboxPortError) return err;
  if (SandboxBackupError.is(err)) {
    return new SandboxPortError(
      err.code === "BACKUP_NOT_FOUND" ? "not_found" : "sandbox_error",
      `${err.code}: ${err.detail}`,
    );
  }
  if (SandboxFileError.is(err)) {
    return new SandboxPortError("sandbox_error", `${err.code} ${err.operation} ${err.path}`);
  }
  return new SandboxPortError("sandbox_error", err instanceof Error ? err.message : String(err));
}

export class CloudflareSandbox implements SandboxPort {
  readonly #c: Container;
  readonly #backup: DirectoryBackup;
  readonly #hub: Fetcher | undefined;
  readonly #egress: ((props: EgressProps) => Fetcher) | undefined;
  readonly #workspace: string;
  readonly #startWaitMs: number;
  readonly #dec = new TextDecoder();

  constructor(deps: CloudflareSandboxDeps) {
    this.#c = deps.container;
    this.#hub = deps.hub;
    this.#egress = deps.egress;
    this.#workspace = deps.workspace ?? "";
    this.#startWaitMs = deps.startWaitMs ?? START_WAIT_MS;
    this.#backup = new DirectoryBackup(deps.container, deps.gateway, {
      binding: deps.backupBinding,
      prefix: deps.backupPrefix,
    });
  }

  get running(): boolean {
    return this.#c.running;
  }

  /**
   * `start()` returns once it has checked its options; a container that then fails to start (a
   * bad image reference, a pull error) shows only in `monitor()`. So wait until `exec` runs in it
   * (exec waits for startup) or `monitor()` settles (it failed or exited), at most `startWaitMs`:
   * a start still going after that counts as started, a container that stopped does not.
   */
  async #started(): Promise<void> {
    let timer: ReturnType<typeof setTimeout> | null = null;
    const exited = this.#c.monitor().then(
      () => Promise.reject(new SandboxPortError("sandbox_error", "the container exited while starting")),
      (e: unknown) =>
        Promise.reject(new SandboxPortError("sandbox_error", `the container failed to start: ${toPortError(e).message}`)),
    );
    // Both settle later too (monitor() when the container stops): never unhandled.
    exited.catch(() => undefined);
    const ready = this.#c.exec(["true"]).then((p) => p.output());
    ready.catch(() => undefined);
    const waited = new Promise<void>((resolve) => {
      timer = setTimeout(resolve, this.#startWaitMs);
    });
    let failure: unknown;
    try {
      await Promise.race([exited, ready, waited]);
    } catch (e) {
      // An exec that failed because the container did: report the container's error if it is in.
      failure = await Promise.race([exited, Promise.resolve()]).then(
        () => e,
        (err: unknown) => err,
      );
    } finally {
      if (timer !== null) clearTimeout(timer);
    }
    if (failure === undefined && this.#c.running) return;
    // Never leave a half-started container behind a failed start.
    if (this.#c.running) await this.#c.destroy().catch(() => undefined);
    throw failure ?? new SandboxPortError("sandbox_error", "the container stopped while starting");
  }

  /**
   * Registers the container's intercepts. They last only as long as the container, so each
   * start registers them again, before `start()` (the HTTPS CA file must exist when the
   * entrypoint runs). Order matters: a hostname registered after the catch-alls gets nothing,
   * so hub.internal and the backup gateway come first, then, with `outbound`, every other
   * HTTPS (`*`) and HTTP request goes to the outbound handler, which allows, injects or refuses
   * and logs. Two catch-alls use 4 of the container's 128 intercept entries whatever the
   * allowlist's size. Without `outbound` nothing else resolves (egress fully off).
   */
  async #intercept(outbound: Outbound | undefined): Promise<void> {
    if (this.#hub) await this.#c.interceptOutboundHttp(HUB_INTERNAL_HOST, this.#hub);
    if (!outbound) return;
    if (!this.#egress) {
      throw new SandboxPortError("sandbox_error", "the outbound handler is not configured: refusing to start with egress rules");
    }
    await this.#backup.intercept();
    const handler = this.#egress({
      workspace: this.#workspace,
      allow: outbound.allow,
      rules: outbound.rules,
      ...(outbound.refresh ? { refresh: outbound.refresh } : {}),
      ...(outbound.borrow ? { borrow: outbound.borrow } : {}),
    });
    await this.#c.interceptOutboundHttps("*", handler);
    await this.#c.interceptAllOutboundHttp(handler);
  }

  /** The main process's env: with the outbound handler on, the tools trust its CA. */
  #env(opts: Pick<StartOpts, "env" | "outbound">): Record<string, string> | undefined {
    if (!opts.outbound) return opts.env;
    return { ...CA_ENV, ...(opts.env ?? {}) };
  }

  async start(opts: StartOpts): Promise<void> {
    try {
      const image = resolveImage(this.#c.images ?? {}, opts.image);
      await this.#intercept(opts.outbound);
      // Egress is off: only the intercepts above resolve. The env is the hub's short-lived
      // machine credential and where to dial, nothing longer-lived; credentials stay in the
      // outbound handler's props. `idle` swaps the runner for `sleep infinity` (see StartMode).
      const env = this.#env(opts);
      this.#c.start({
        image,
        instance: opts.instance,
        enableInternet: false,
        ...(env ? { env } : {}),
        ...(opts.mode === "idle" ? { entrypoint: [...IDLE_ENTRYPOINT] } : {}),
      });
      await this.#started();
    } catch (e) {
      throw toPortError(e);
    }
  }

  async startFromSnapshot(opts: Omit<StartOpts, "image"> & { id: string }): Promise<void> {
    try {
      if (this.#c.running) await this.#c.destroy();
      await this.#intercept(opts.outbound);
      const env = this.#env(opts);
      this.#c.start({
        containerSnapshot: { id: opts.id },
        instance: opts.instance,
        enableInternet: false,
        ...(env ? { env } : {}),
        ...(opts.mode === "idle" ? { entrypoint: [...IDLE_ENTRYPOINT] } : {}),
      });
      await this.#started();
    } catch (e) {
      throw toPortError(e);
    }
  }

  async keepAlive(ms: number): Promise<void> {
    try {
      if (this.#c.running) await this.#c.setInactivityTimeout(ms);
    } catch (e) {
      throw toPortError(e);
    }
  }

  async stop(): Promise<void> {
    try {
      if (this.#c.running) await this.#c.destroy();
    } catch (e) {
      throw toPortError(e);
    }
  }

  async snapshot(name?: string): Promise<PortSnapshot> {
    try {
      const s = await this.#c.snapshotContainer(name ? { name } : undefined);
      return { id: s.id, size: s.size, ...(s.name ? { name: s.name } : {}) };
    } catch (e) {
      throw toPortError(e);
    }
  }

  async backup(dir: string, name?: string): Promise<BackupHandle> {
    try {
      const r = await this.#backup.backup({ dir, ...(name ? { name } : {}), gitignore: true });
      return { ...r };
    } catch (e) {
      throw toPortError(e);
    }
  }

  async restoreBackup(handle: BackupHandle, dir?: string): Promise<void> {
    try {
      // The record is plain data that round-tripped through JSON; the SDK re-checks sha256 on restore.
      const record = handle as unknown as DirectoryBackupRecord;
      await this.#backup.restore(record, dir ? { dir } : undefined);
    } catch (e) {
      throw toPortError(e);
    }
  }

  async deleteBackup(handle: BackupHandle): Promise<void> {
    try {
      await this.#backup.delete(handle as unknown as DirectoryBackupRecord);
    } catch (e) {
      throw toPortError(e);
    }
  }

  async exec(
    cmd: string[],
    opts: { env?: Record<string, string>; cwd?: string },
  ): Promise<PortExecResult> {
    try {
      const p = await this.#c.exec(cmd, {
        ...(opts.env ? { env: opts.env } : {}),
        ...(opts.cwd ? { cwd: opts.cwd } : {}),
      });
      const out = await p.output();
      return {
        exitCode: out.exitCode,
        stdout: this.#dec.decode(out.stdout),
        stderr: this.#dec.decode(out.stderr),
      };
    } catch (e) {
      throw toPortError(e);
    }
  }

  /**
   * `exec` with a pseudo-terminal and piped stdin (M4-008b). `user` sets the process's Linux user,
   * so the files Claude Code writes (its login among them) belong to `harness`; in a deployed
   * container it does not restrict what the process may read (Containers docs, exec()).
   */
  async terminal(cmd: string[], opts: TerminalOpts): Promise<PortTerminal> {
    try {
      const p = await this.#c.exec(cmd, {
        pty: { cols: opts.cols, rows: opts.rows },
        stdin: "pipe",
        user: opts.user,
        env: opts.env,
        cwd: opts.cwd,
      });
      if (!p.stdin || !p.stdout) throw new SandboxPortError("sandbox_error", "the terminal has no stdin or stdout");
      const writer = p.stdin.getWriter();
      return {
        write: (bytes) => writer.write(bytes),
        output: p.stdout as ReadableStream<Uint8Array>,
        exited: p.exitCode,
        resize: (cols, rows) => p.resize(cols, rows),
        kill: () => p.kill(),
      };
    } catch (e) {
      throw toPortError(e);
    }
  }

  async fetchPort(port: number, request: Request): Promise<Response> {
    try {
      return await this.#c.getTcpPort(port).fetch(request);
    } catch (e) {
      throw toPortError(e);
    }
  }
}
