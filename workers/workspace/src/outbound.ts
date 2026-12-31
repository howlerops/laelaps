// The outbound handler (M4-004, plan §4.3 Credentials and Egress). The container starts with
// `enableInternet: false`; the Workspace DO routes every HTTP and HTTPS request it makes to the
// `Egress` entrypoint (index.ts), whose props carry this workspace's allowlist and credential
// rules. This module is the handler's logic, pure over its dependencies so vitest runs it:
//
// - a host not on the allowlist is refused (403) and logged;
// - on a host with credential rules, a client's own `authorization`, `proxy-authorization` and
//   each rule's header are always dropped, GitHub admin paths are refused (403, logged), and the
//   rule's header is set only for HTTPS requests whose path matches one of its prefixes;
// - the request goes on with `redirect: "manual"`, so an injected credential never follows a
//   redirect to another host.
//
// The hostname is read from the request URL (the Host header, which the container controls),
// never trusted from the intercept: the allowlist and the rules are checked against it.
//
// GitHub App tokens (M6-001b) last an hour; a rule with `expiresMs` is one. Within
// REFRESH_BEFORE_MS of its expiry the handler asks the hub for fresh tokens (`askForFresh`, over
// this Worker's `A2A` service binding, with the start's refresh grant), keeps them in memory
// (`FreshTokens`, per grant, never stored or logged) and injects the fresh one. A token past its
// expiry is never injected: the request gets 503 until a refresh, a wake or a new start.

import { gunzipSync } from "node:zlib";
import { placeholderOf, readTokenBody, refusal } from "./borrow";
import { checkInstructionPush, instructionApiWrite } from "./instructionguard";
import { checkApiBody, checkReceivePack, needsCheck, refusalText, refusedPushAnswer, type Finding } from "./pushguard";
import {
  BORROW_BODY_LIMIT,
  BORROW_PREFIX,
  OPENAI_TOKEN_HOST,
  OPENAI_TOKEN_PATH,
  type BorrowRefreshRequest,
  type BorrowRefreshResponse,
  type CredentialRule,
  type RefreshGrant,
} from "./types";

/** What the DO gives the port at a start: the allowlist (credential hosts included) and rules. */
export interface Outbound {
  allow: string[];
  rules: CredentialRule[];
  /** How to get fresh GitHub App tokens for the rules with `expiresMs` (M6-001b). */
  refresh?: RefreshGrant;
  /**
   * A copy that borrows its source's ChatGPT session (M4-009b, borrow.ts): the source's DO name
   * and workspace id. Its placeholder refreshes go to that DO; the placeholder goes nowhere else.
   */
  borrow?: { source: string; id: string };
  /**
   * The credential check on pushes and GitHub API bodies (M4-014d, pushguard.ts). On unless the
   * start said `false`.
   */
  pushCheck?: boolean;
}

/** The props of the `Egress` entrypoint: runtime memory only, never visible to the container. */
export interface EgressProps extends Outbound {
  /** The workspace, for logs. */
  workspace: string;
}

export type EgressEvent = "egress_denied" | "egress_credential" | "egress_refresh" | "egress_borrow" | "egress_ci_push";

/** One log line. It never holds a credential, a header value or a query string. */
export interface EgressLog {
  event: EgressEvent;
  workspace: string;
  method: string;
  host: string;
  path: string;
  reason?:
    | "host"
    | "scheme"
    | "admin_path"
    | "path"
    | "credential_unavailable"
    | "credential_expired"
    | "refresh_failed"
    | "borrowed_elsewhere"
    | "credential_in_push"
    | "instruction_unapproved"
    | "push_unreadable"
    | "read_only";
  /** For `credential_in_push`: what kind of credential or file (never its value). */
  found?: string;
  /** For `egress_borrow`: the status the source answered (never its body). */
  status?: number;
  binding?: string;
}

export interface EgressDeps {
  /** Sends the request on (the Worker's `fetch`, redirects not followed). */
  fetch(request: Request): Promise<Response>;
  /**
   * M4-014e: what a pushed commit holds of AGENTS.md and CLAUDE.md, from the workspace's DO
   * (instructionguard.ts). Without it, pushes are not checked for those files.
   */
  instructionTree?(sha: string): Promise<string>;
  /** Reads a Secrets Store secret by name; `null` when its binding is missing or empty. */
  secret(name: string): Promise<string | null>;
  log(entry: EgressLog): void;
  /**
   * Asks the hub for fresh GitHub App tokens with a refresh grant (`askForFresh`); null when it
   * cannot. Without it (or `fresh`) tokens are used until they expire.
   */
  refresh?(grant: RefreshGrant): Promise<FreshRule[] | null>;
  /** The fresh tokens this isolate holds (one `FreshTokens` per Worker isolate). */
  fresh?: FreshTokens;
  /**
   * Asks the hub, before a push to `repo` (owner/name) on github.com, for a token that may change
   * CI files (`askForPush`, M1A-017f): a value only when the repo's switch is off and the
   * workspace's owner said yes to a CI change there within the hour. Used for that push alone,
   * never kept. Null: the push goes with the usual token.
   */
  pushToken?(grant: RefreshGrant, repo: string): Promise<string | null>;
  now?(): number;
  /**
   * Hands a copy's ChatGPT refresh to its source's DO (M4-009b, `borrowRefresh` on the DO named
   * `source`). Without it a borrowing copy's refresh gets 503.
   */
  borrow?(source: string, request: BorrowRefreshRequest): Promise<BorrowRefreshResponse>;
}

/** The repo (owner/name) of a git push to github.com, from `/owner/name(.git)/git-receive-pack`. */
export function pushRepo(host: string, path: string): string | null {
  if (host !== "github.com") return null;
  const m = /^\/([A-Za-z0-9-]{1,39})\/([A-Za-z0-9._-]{1,100}?)(?:\.git)?\/git-receive-pack$/.exec(path);
  return m ? `${m[1]}/${m[2]}` : null;
}

/**
 * Asks the hub for a push token (M1A-017f): `POST /internal/workspaces/{id}/credentials/push` with
 * the grant and the repo. Null on any failure or when the hub gives none; nothing is logged.
 */
export async function askForPush(a2a: Pick<Fetcher, "fetch"> | undefined, grant: RefreshGrant, repo: string): Promise<string | null> {
  if (!a2a) return null;
  try {
    const url = `https://a2a.internal/internal/workspaces/${encodeURIComponent(grant.workspaceId)}/credentials/push`;
    const response = await a2a.fetch(url, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ ...grant, repo }),
    });
    if (!response.ok) return null;
    const value = ((await response.json()) as { value?: unknown } | null)?.value;
    return typeof value === "string" && FRESH_VALUE.test(value) ? value : null;
  } catch {
    return null;
  }
}

/** Ask for fresh tokens this long before a token expires. */
export const REFRESH_BEFORE_MS = 5 * 60 * 1000;
/** After a failed refresh, wait this long before asking again. */
export const REFRESH_RETRY_MS = 30 * 1000;

/** A fresh token for one rule (by its id) and when it expires. */
export interface FreshRule {
  id: string;
  value: string;
  expiresMs: number;
}

interface FreshEntry {
  rules: Map<string, FreshRule>;
  pending?: Promise<void>;
  failedAt?: number;
}

/**
 * Fresh GitHub App tokens, per refresh grant, in this isolate's memory only. A refresh in flight
 * is shared by every request that needs it, and a failed one is not asked again for
 * REFRESH_RETRY_MS. At most `limit` grants are kept (the oldest goes first).
 */
export class FreshTokens {
  readonly #entries = new Map<string, FreshEntry>();
  constructor(readonly limit = 256) {}

  get(grant: RefreshGrant, id: string): FreshRule | undefined {
    return this.#entries.get(grant.grant)?.rules.get(id);
  }

  /** Refreshes `grant`'s tokens with `ask`, unless a refresh is under way or just failed. */
  async refresh(grant: RefreshGrant, ask: (g: RefreshGrant) => Promise<FreshRule[] | null>, now: number): Promise<boolean> {
    let entry = this.#entries.get(grant.grant);
    if (!entry) {
      entry = { rules: new Map() };
      this.#entries.set(grant.grant, entry);
      while (this.#entries.size > this.limit) {
        const oldest = this.#entries.keys().next().value;
        if (oldest === undefined) break;
        this.#entries.delete(oldest);
      }
    }
    if (entry.failedAt !== undefined && now - entry.failedAt < REFRESH_RETRY_MS) return false;
    const held = entry;
    if (!held.pending) {
      held.pending = (async () => {
        const fresh = await ask(grant).catch(() => null);
        if (fresh === null) {
          held.failedAt = now;
        } else {
          held.failedAt = undefined;
          for (const r of fresh) held.rules.set(r.id, r);
        }
      })().finally(() => {
        held.pending = undefined;
      });
    }
    await held.pending;
    return held.failedAt === undefined;
  }
}

const FRESH_VALUE = /^[^\r\n\u0000]{1,8192}$/;

/**
 * Asks the hub (the A2A Worker, through this Worker's `A2A` service binding) for fresh GitHub App
 * tokens: `POST /internal/workspaces/{id}/credentials/refresh` with the grant. Null on any
 * failure; nothing about the answer is logged.
 */
export async function askForFresh(a2a: Pick<Fetcher, "fetch"> | undefined, grant: RefreshGrant): Promise<FreshRule[] | null> {
  if (!a2a) return null;
  try {
    const url = `https://a2a.internal/internal/workspaces/${encodeURIComponent(grant.workspaceId)}/credentials/refresh`;
    const response = await a2a.fetch(url, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(grant),
    });
    if (!response.ok) return null;
    const body: unknown = await response.json();
    const list = (body as { credentials?: unknown } | null)?.credentials;
    if (!Array.isArray(list)) return null;
    const out: FreshRule[] = [];
    for (const raw of list) {
      const r = raw as Record<string, unknown> | null;
      const id = r?.["id"];
      const value = r?.["value"];
      const expiresMs = r?.["expiresMs"];
      if (typeof id !== "string" || typeof value !== "string" || !FRESH_VALUE.test(value) || !Number.isSafeInteger(expiresMs)) {
        return null;
      }
      out.push({ id, value, expiresMs: expiresMs as number });
    }
    return out;
  } catch {
    return null;
  }
}

/**
 * The value to inject for a rule with `expiresMs` (a GitHub App token): the newest one this
 * isolate has, refreshed first when it is within REFRESH_BEFORE_MS of expiring; null when the
 * newest one has expired.
 */
async function expiringValue(rule: CredentialRule, props: EgressProps, deps: EgressDeps, base: Omit<EgressLog, "event">): Promise<string | null> {
  const now = deps.now?.() ?? Date.now();
  const grant = props.refresh;
  let current = { value: rule.value ?? "", expiresMs: rule.expiresMs ?? 0 };
  const newest = () => {
    const fresh = grant ? deps.fresh?.get(grant, rule.id) : undefined;
    if (fresh && fresh.expiresMs > current.expiresMs) current = fresh;
  };
  newest();
  if (now >= current.expiresMs - REFRESH_BEFORE_MS && grant && deps.refresh && deps.fresh) {
    const ask = deps.refresh.bind(deps);
    const ok = await deps.fresh.refresh(grant, ask, now);
    deps.log({ event: "egress_refresh", ...base, binding: rule.id, ...(ok ? {} : { reason: "refresh_failed" as const }) });
    newest();
  }
  return now >= current.expiresMs ? null : current.value;
}

/** The Workspace Worker binding a Secrets Store secret is read through: `SS_` and its name, `-` as `_`. */
export function storeBinding(name: string): string {
  return `SS_${name.replace(/-/g, "_")}`;
}

/** Reads a Secrets Store secret through its binding in `env` (see `storeBinding`). */
export async function readStoreSecret(env: object, name: string): Promise<string | null> {
  const binding = (env as Record<string, unknown>)[storeBinding(name)];
  if (typeof binding !== "object" || binding === null) return null;
  const get = (binding as { get?: unknown }).get;
  if (typeof get !== "function") return null;
  try {
    const value: unknown = await (get as () => Promise<unknown>).call(binding);
    return typeof value === "string" && value !== "" ? value : null;
  } catch {
    return null;
  }
}

/** Whether a rule's path prefix covers `path` (see `CredentialRule.paths`). */
export function pathMatches(prefix: string, path: string): boolean {
  if (prefix === "/*") return true;
  if (prefix.endsWith("/*")) {
    const base = prefix.slice(0, -2);
    return path === base || path.startsWith(`${base}/`);
  }
  return path === prefix;
}

/** The rule for `host` + `path`: the one with the longest matching prefix, or null. */
export function matchRule(rules: readonly CredentialRule[], host: string, path: string): CredentialRule | null {
  let best: CredentialRule | null = null;
  let bestLen = -1;
  for (const rule of rules) {
    if (rule.host !== host) continue;
    for (const prefix of rule.paths) {
      if (pathMatches(prefix, path) && prefix.length > bestLen) {
        best = rule;
        bestLen = prefix.length;
      }
    }
  }
  return best;
}

// Kept in step with crates/hub/src/credentials/mod.rs (REPO_ADMIN), which refuses bindings that
// name these paths; the handler refuses requests to them as well.
const REPO_ADMIN = new Set([
  "hooks",
  "keys",
  "collaborators",
  "invitations",
  "environments",
  "rulesets",
  "transfer",
  "pages",
  "autolinks",
  "vulnerability-alerts",
  "automated-security-fixes",
  "private-vulnerability-reporting",
  "interaction-limits",
]);
const REPO_ADMIN_UNDER: Record<string, ReadonlySet<string>> = {
  actions: new Set(["secrets", "variables", "permissions", "runners", "oidc"]),
  dependabot: new Set(["secrets"]),
  codespaces: new Set(["secrets"]),
};
const TOP_ADMIN = new Set(["admin", "enterprises", "authorizations", "applications", "app", "app-manifests"]);
const USER_ADMIN = new Set(["keys", "gpg_keys", "ssh_signing_keys", "emails"]);
const ORG_ADMIN = new Set([
  "hooks",
  "members",
  "memberships",
  "outside_collaborators",
  "invitations",
  "actions",
  "dependabot",
  "codespaces",
  "credential-authorizations",
  "personal-access-tokens",
  "personal-access-token-requests",
  "security-managers",
  "organization-roles",
]);

/**
 * Whether a request is a GitHub admin call (repo settings, hooks, deploy keys, collaborators,
 * secrets, branch protection, org and account administration): refused on a credential host
 * whatever the rules say. Other hosts have no admin paths here.
 */
export function isAdminPath(host: string, method: string, path: string): boolean {
  const segs = path.split("/").filter((s) => s !== "");
  if (host === "github.com") {
    return segs[0] === "settings" || (segs.length >= 3 && segs[2] === "settings");
  }
  if (host !== "api.github.com") return false;
  const [first, second, third, fourth] = segs;
  if (first === undefined) return false;
  if (TOP_ADMIN.has(first)) return true;
  if (first === "user" && second !== undefined && USER_ADMIN.has(second)) return true;
  if (first === "orgs" && third !== undefined && ORG_ADMIN.has(third)) return true;
  if (first === "repos" && segs.length >= 3) {
    // DELETE /repos/o/r deletes the repo; PATCH changes its settings.
    if (segs.length === 3) return method === "DELETE" || method === "PATCH";
    if (fourth === undefined) return false;
    if (REPO_ADMIN.has(fourth)) return true;
    const under = REPO_ADMIN_UNDER[fourth];
    if (under && segs[4] !== undefined && under.has(segs[4])) return true;
    if (fourth === "branches" && segs[5] === "protection") return true;
    // An agent opens pull requests for a person to review; it never merges one, or a branch, into
    // another (Dec 27): a merge to main would land its CI files there, where the deploy key is.
    if (method === "PUT" && fourth === "pulls" && segs[5] === "merge") return true;
    if (method === "POST" && fourth === "merges" && segs.length === 4) return true;
  }
  return false;
}

/** Fills a rule's format with the value: `{}` as is, `{basic:USER}` as base64 of `USER:value`. */
export function renderHeader(format: string, value: string): string {
  const basic = /\{basic:([^{}]*)\}/.exec(format);
  if (basic) {
    const pair = new TextEncoder().encode(`${basic[1]}:${value}`);
    let bin = "";
    for (const b of pair) bin += String.fromCharCode(b);
    return format.replace(basic[0], btoa(bin));
  }
  return format.replace("{}", value);
}

// Paths whose meaning the upstream may decode differently from the prefix check.
const AMBIGUOUS_PATH = /%2f|%5c|\\/i;

/**
 * Every refusal of a host or a send says "egress policy": Teumi's fetch tool looks for those
 * words to tell a workspace's refusal from the site's own answer (Dec 29).
 */
function deny(): Response {
  return new Response("Forbidden by the workspace's egress policy\n", { status: 403 });
}

/** Whether `text` holds the placeholder prefix, as is or percent-encoded. */
function mentions(text: string): boolean {
  if (text.includes(BORROW_PREFIX)) return true;
  if (!text.includes("%")) return false;
  try {
    return decodeURIComponent(text.replace(/\+/g, " ")).includes(BORROW_PREFIX);
  } catch {
    return text.toLowerCase().includes(encodeURIComponent(BORROW_PREFIX).toLowerCase());
  }
}

function borrowedElsewhere(): Response {
  return new Response(
    JSON.stringify({
      error: "laelaps_borrow_refused",
      error_description: "this workspace borrows its ChatGPT sign-in; its placeholder goes only to a refresh",
    }),
    { status: 400, headers: { "content-type": "application/json" } },
  );
}

/**
 * A borrowing copy's request (M4-009b): a placeholder refresh to OpenAI's token endpoint goes to
 * the source's DO, and the answer comes back as OpenAI's would; the placeholder anywhere else
 * (another path or host, a header, the URL, a revoke) is refused with 400. Bodies are read on
 * OpenAI's sign-in host only, where a refresh token is sent; other hosts' bodies stream on
 * unread. Returns the answer, or the request to send on (its body re-read if it was read).
 */
async function borrowed(
  request: Request,
  url: URL,
  host: string,
  props: EgressProps & { borrow: { source: string; id: string } },
  deps: EgressDeps,
  base: Omit<EgressLog, "event">,
): Promise<Response | Request> {
  const refuse = () => {
    deps.log({ event: "egress_denied", ...base, reason: "borrowed_elsewhere" });
    return borrowedElsewhere();
  };
  if (mentions(url.href)) return refuse();
  for (const [, value] of request.headers) if (mentions(value)) return refuse();
  if (host !== OPENAI_TOKEN_HOST || request.body === null) return request;
  const body = await request.text();
  const unread = new Request(request, { body });
  if (!mentions(body)) return unread;
  const contentType = request.headers.get("content-type") ?? "";
  const fields = readTokenBody(body, contentType);
  const refresh =
    request.method === "POST" &&
    url.pathname === OPENAI_TOKEN_PATH &&
    url.search === "" &&
    body.length <= BORROW_BODY_LIMIT &&
    fields?.["grant_type"] === "refresh_token" &&
    fields["refresh_token"] === placeholderOf(props.borrow.id);
  if (!refresh) return refuse();
  if (!deps.borrow) {
    deps.log({ event: "egress_borrow", ...base, status: 503 });
    const r = refusal(503, "this workspace cannot reach the workspace it borrows its sign-in from");
    return new Response(r.body, { status: r.status, headers: { "content-type": r.contentType } });
  }
  let answer: BorrowRefreshResponse;
  try {
    answer = await deps.borrow(props.borrow.source, { copy: props.workspace, body, contentType });
  } catch {
    answer = refusal(503, "the workspace this one borrows its sign-in from did not answer");
  }
  deps.log({ event: "egress_borrow", ...base, status: answer.status });
  return new Response(answer.body, { status: answer.status, headers: { "content-type": answer.contentType } });
}

/**
 * Hosts whose plain-HTTP requests from the sandbox go on as HTTPS (M4-014c). Teumi's own TLS
 * client does not complete a handshake with the workspace's HTTPS intercept, so the runner points
 * it at `http://api.anthropic.com`; that leg ends at this handler, on the same machine, and only
 * HTTPS leaves it. Plain HTTP to these hosts never goes out as plain HTTP.
 */
export const UPGRADE_TO_HTTPS: ReadonlySet<string> = new Set(["api.anthropic.com"]);

/** `request` with its URL moved to `https:` on the default port, everything else kept. */
function upgraded(request: Request, url: URL): Request {
  const secure = new URL(url.toString());
  secure.protocol = "https:";
  secure.port = "";
  return new Request(secure.toString(), request);
}

/** Reads a body to check (M4-014d) and gives back a request that still carries it. */
async function checkBody(
  request: Request,
  kind: "pack" | "api",
  credentials = true,
): Promise<{ request: Request; refuse?: string; found?: Finding; plain?: Uint8Array }> {
  const bytes = new Uint8Array(await request.arrayBuffer());
  const again = new Request(request, { body: bytes.length > 0 ? bytes : null });
  if (bytes.length === 0) return { request: again };
  let found: Finding | null = null;
  let plain: Uint8Array;
  try {
    const encoding = (request.headers.get("content-encoding") ?? "").toLowerCase();
    plain = encoding === "gzip" ? new Uint8Array(gunzipSync(bytes)) : bytes;
    if (credentials) found = kind === "pack" ? checkReceivePack(plain) : checkApiBody(new TextDecoder().decode(plain));
  } catch (error) {
    return { request: again, refuse: refusalText(null, error instanceof Error ? error.message : String(error)) };
  }
  return found ? { request: again, refuse: refusalText(found), found, plain } : { request: again, plain };
}

/** A GitHub API GET with the workspace's own credential rules (M4-014e): JSON, or null on 404. */
async function githubGet(path: string, props: EgressProps, deps: EgressDeps): Promise<unknown> {
  const request = new Request(`https://api.github.com${path}`, {
    headers: { accept: "application/vnd.github+json", "user-agent": "laelaps-push-check" },
  });
  const response = await handleEgress(request, props, { ...deps, instructionTree: undefined });
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`GitHub answered ${response.status}`);
  return response.json();
}

/** The refusal of a push whose AGENTS.md or CLAUDE.md change could not be checked. */
function instructionUnchecked(error: unknown): string {
  const why = error instanceof Error ? error.message : String(error);
  return `Laelaps refused this push to GitHub: it could not check its AGENTS.md and CLAUDE.md files (${why}). Try the push again.\n`;
}

/**
 * Hosts every cloud task may download from, though its allowlist does not name them (Jacob,
 * Dec 29 17:35Z: "Yes, allow those three", npm, crates.io and nsh.dev): npm's registry (package
 * documents and tarballs), crates.io's sparse index and its download host, and nsh.dev. Reads
 * only (GET and HEAD): `npm publish` is a PUT to the registry and is refused; `cargo publish`
 * goes to crates.io's API host, which is not here. No credential is added for them. A workspace
 * whose allowlist names one of them keeps it as it is.
 */
export const READ_ONLY_HOSTS: readonly string[] = ["registry.npmjs.org", "index.crates.io", "static.crates.io", "nsh.dev"];
const READ_METHODS = new Set(["GET", "HEAD"]);

/** Handles one request from the sandbox. */
export async function handleEgress(request: Request, props: EgressProps, deps: EgressDeps): Promise<Response> {
  let url = new URL(request.url);
  if (url.protocol === "http:" && UPGRADE_TO_HTTPS.has(url.hostname.toLowerCase())) {
    request = upgraded(request, url);
    url = new URL(request.url);
  }
  const host = url.hostname.toLowerCase();
  const path = url.pathname;
  const base = { workspace: props.workspace, method: request.method, host, path };
  if (url.protocol !== "https:" && url.protocol !== "http:") {
    deps.log({ event: "egress_denied", ...base, reason: "scheme" });
    return deny();
  }
  if (!props.allow.includes(host)) {
    if (!READ_ONLY_HOSTS.includes(host)) {
      deps.log({ event: "egress_denied", ...base, reason: "host" });
      return deny();
    }
    if (!READ_METHODS.has(request.method)) {
      deps.log({ event: "egress_denied", ...base, reason: "read_only" });
      return new Response(`Forbidden by the workspace's egress policy: cloud tasks may only download from ${host}, not send to it.\n`, {
        status: 403,
        headers: { "content-type": "text/plain; charset=utf-8" },
      });
    }
    return deps.fetch(new Request(request, { redirect: "manual" }));
  }
  if (props.borrow) {
    const handled = await borrowed(request, url, host, { ...props, borrow: props.borrow }, deps, base);
    if (handled instanceof Response) return handled;
    request = handled;
  }
  // The credential check has an off switch (pushCheck); the AGENTS.md check (M4-014e) has none.
  const kind = needsCheck(host, request.method, path);
  const credentials = props.pushCheck !== false && kind !== null;
  const instructions = (kind === "pack" && deps.instructionTree !== undefined) || kind === "api";
  if (kind && (credentials || instructions)) {
    const checked = await checkBody(request, kind, credentials);
    const refused = (text: string, reason: EgressLog["reason"], found?: string) => {
      deps.log({ event: "egress_denied", ...base, reason, ...(found ? { found } : {}) });
      // Dec 29: git shows a refusal only in its own words, so a push gets them.
      const answer = kind === "pack" && checked.plain ? refusedPushAnswer(checked.plain, text) : null;
      return answer ?? new Response(text, { status: 403, headers: { "content-type": "text/plain; charset=utf-8" } });
    };
    if (checked.refuse !== undefined) return refused(checked.refuse, checked.found ? "credential_in_push" : "push_unreadable", checked.found?.kind);
    if (kind === "pack" && deps.instructionTree !== undefined && checked.plain) {
      const tree = deps.instructionTree!;
      let refusal: string | null;
      try {
        refusal = await checkInstructionPush(path, checked.plain, { tree, github: (p) => githubGet(p, props, deps) });
      } catch (error) {
        return refused(instructionUnchecked(error), "push_unreadable");
      }
      if (refusal) return refused(refusal, "instruction_unapproved");
    }
    if (kind === "api" && checked.plain) {
      const refusal = instructionApiWrite(request.method, path, new TextDecoder().decode(checked.plain));
      if (refusal) return refused(refusal, "instruction_unapproved");
    }
    request = checked.request;
  }
  const hostRules = props.rules.filter((r) => r.host === host);
  const headers = new Headers(request.headers);
  if (hostRules.length > 0) {
    // The sandbox never authenticates to a credential host itself.
    headers.delete("authorization");
    headers.delete("proxy-authorization");
    for (const r of hostRules) headers.delete(r.header);
    if (isAdminPath(host, request.method, path)) {
      deps.log({ event: "egress_denied", ...base, reason: "admin_path" });
      return deny();
    }
    // Credentials go over HTTPS only; plain HTTP to the host goes on without them.
    const rule = url.protocol === "https:" ? matchRule(hostRules, host, path) : null;
    if (rule) {
      if (AMBIGUOUS_PATH.test(url.pathname)) {
        deps.log({ event: "egress_denied", ...base, reason: "path", binding: rule.id });
        return deny();
      }
      let value =
        rule.expiresMs !== undefined
          ? await expiringValue(rule, props, deps, base)
          : (rule.value ?? (rule.secret !== undefined ? await deps.secret(rule.secret) : null));
      // M1A-017f: a push the workspace's owner allowed a CI change for goes with a token that may
      // change CI files, for this push alone.
      const repo = rule.expiresMs !== undefined && request.method === "POST" ? pushRepo(host, path) : null;
      if (repo && props.refresh && deps.pushToken) {
        const widened = await deps.pushToken(props.refresh, repo);
        if (widened) {
          value = widened;
          deps.log({ event: "egress_ci_push", ...base, binding: rule.id });
        }
      }
      if (value === null || value === "") {
        const reason = rule.expiresMs !== undefined ? "credential_expired" : "credential_unavailable";
        deps.log({ event: "egress_denied", ...base, reason, binding: rule.id });
        return new Response("The workspace's credential for this host is not available\n", { status: 503 });
      }
      headers.set(rule.header, renderHeader(rule.format, value));
      deps.log({ event: "egress_credential", ...base, binding: rule.id });
    }
  }
  return deps.fetch(new Request(request, { headers, redirect: "manual" }));
}

const KEY_PATTERNS: readonly RegExp[] = [
  /sk-ant-[A-Za-z0-9_-]{8,}/,
  /\bgh[pousr]_[A-Za-z0-9]{16,}/,
  /github_pat_[A-Za-z0-9_]{16,}/,
];
const PLACEHOLDER = /^(|\$\{?[A-Za-z_][A-Za-z0-9_]*\}?|<[^<>]*>|__[A-Z0-9_]+__|placeholder|changeme|dummy|unset|none|x+)$/i;

/**
 * Whether an env entry carries something shaped like a key: an Anthropic key (`sk-ant-…`), a
 * GitHub token (`ghp_…` and its kin, `github_pat_…`) or a `*_API_KEY` that is not a
 * placeholder. Keys reach the sandbox only through the outbound handler, never its env.
 */
export function keyShaped(name: string, value: string): boolean {
  if (KEY_PATTERNS.some((p) => p.test(value))) return true;
  return /(^|_)API_KEY$/i.test(name) && !PLACEHOLDER.test(value.trim());
}
