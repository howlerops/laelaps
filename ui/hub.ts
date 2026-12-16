// The hub client (docs/specs/client-api.md): one request wrapper, the session in storage, and the
// shapes the screens read. A 401 on an authenticated call ends the session (the app shows
// sign-in again). Every POST that changes something carries an Idempotency-Key (§3).

import { platform, signal, Storage, UrlScheme } from "nsh";

export type Session = {
  token: string;
  expires_at?: string;
  user?: { id: string; display_name?: string };
  org?: { id: string; name?: string };
  role?: string;
};

export type Presence = { state: string; since?: string };
export type Machine = {
  machine_id: string;
  name: string;
  kind?: string;
  presence?: Presence;
  capabilities?: { harnesses?: string[] };
};
export type InterruptOption = { option_id: string; name: string; kind?: string };
export type PendingInterrupt = {
  interrupt_id: string;
  title?: string;
  kind: string;
  options: InterruptOption[];
};
export type ThreadRow = {
  thread_id: string;
  title?: string | null;
  machine_id: string;
  agent?: string;
  status: string;
  updated_at?: string;
  workspace?: string | null;
  pending_interrupts?: PendingInterrupt[];
};

const SESSION_KEY = "sm.session";
const HUB_KEY = "sm.hub";

export class ApiError extends Error {
  status: number;
  body: Record<string, unknown>;
  code: string;
  constructor(status: number, body: unknown) {
    const parsed = body && typeof body === "object" ? (body as Record<string, unknown>) : {};
    super(typeof parsed.message === "string" ? parsed.message : `HTTP ${status}`);
    this.status = status;
    this.body = parsed;
    this.code = typeof parsed.error === "string" ? parsed.error : "error";
  }
}

/** The hub's base URL (`https://hub.example.com`), without a trailing slash. */
export const hub = signal<string | null>(null);
/** The confirmed session, or null when signed out. */
export const session = signal<Session | null>(null);
/** Shown on the sign-in screen once, after the session ended. */
export const notice = signal("");

export function normalizeHub(raw: string): string | null {
  const text = raw.trim().replace(/\/+$/, "");
  if (!/^https?:\/\/[^/\s]+$/.test(text)) return null;
  return text;
}

/** On the web, the origin of the page's address (`https://hub.example.com`), where a hub serves the
 * app at `/` (M7-009b7). Null for any other kind of address. */
export function pageOrigin(address: string | null): string | null {
  const match = /^(https?:\/\/[^/?#\s]+)(?:[/?#]|$)/.exec(address ?? "");
  return match ? normalizeHub(match[1]) : null;
}

/** Whether `origin` is a hub: its `/healthz` answers `{"name":"hub"}`. A dev server, or any other
 * page, is not, and the app asks for the hub's address there. */
export async function isHub(origin: string): Promise<boolean> {
  try {
    const reply = await fetch(`${origin}/healthz`, { headers: { accept: "application/json" } });
    if (!reply.ok) return false;
    const body = (await reply.json()) as { name?: unknown } | null;
    return body?.name === "hub";
  } catch {
    return false;
  }
}

/** Reads the hub and the session: the environment's hub wins, then (on the web) the hub that served
 * the page, then the stored one. */
export async function load(): Promise<void> {
  let fromEnv: string | null = null;
  try {
    fromEnv = normalizeHub(process.env.SM_HUB ?? "");
  } catch {
    // no process environment on this platform (the web)
  }
  const origin = !fromEnv && platform.os === "web" ? pageOrigin(UrlScheme.url()) : null;
  const fromPage = origin && (await isHub(origin)) ? origin : null;
  const stored = normalizeHub((await Storage.getItem(HUB_KEY)) ?? "");
  hub.set(fromEnv ?? fromPage ?? stored);
  try {
    const raw = JSON.parse((await Storage.getItem(SESSION_KEY)) ?? "null");
    session.set(raw && typeof raw.token === "string" ? (raw as Session) : null);
  } catch {
    session.set(null);
  }
}

export async function setHub(base: string): Promise<void> {
  hub.set(base);
  await Storage.setItem(HUB_KEY, base);
}

export async function saveSession(value: Session): Promise<void> {
  session.set(value);
  await Storage.setItem(SESSION_KEY, JSON.stringify(value));
}

export async function clearSession(message = ""): Promise<void> {
  notice.set(message);
  session.set(null);
  await Storage.removeItem(SESSION_KEY);
}

let counter = 0;
/** A fresh id with a prefix (`tk_…`, an Idempotency-Key). */
export function newId(prefix: string): string {
  counter += 1;
  const random = Math.floor(Math.random() * 2 ** 32).toString(36);
  return `${prefix}_${Date.now().toString(36)}${random}${counter.toString(36)}`;
}

/** `key`: true sends a fresh Idempotency-Key; a string sends that one (the outbox retries with it). */
type Options = { body?: unknown; token?: string; auth?: boolean; key?: boolean | string };

/** One call. Resolves to the JSON body (null when empty); rejects with ApiError. */
export async function request<T = unknown>(method: string, path: string, options: Options = {}): Promise<T> {
  const base = hub();
  if (!base) throw new ApiError(0, { error: "no_hub", message: "No hub is set." });
  const auth = options.auth ?? true;
  const headers: Record<string, string> = {};
  if (options.body !== undefined) headers["content-type"] = "application/json";
  if (options.key) headers["idempotency-key"] = typeof options.key === "string" ? options.key : newId("idk");
  const bearer = options.token ?? (auth ? session()?.token : undefined);
  if (bearer) headers.authorization = `Bearer ${bearer}`;
  const response = await fetch(`${base}${path}`, {
    method,
    headers,
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
  });
  const text = await response.text();
  let parsed: unknown = null;
  try {
    parsed = text ? JSON.parse(text) : null;
  } catch {
    parsed = null;
  }
  if (!response.ok) {
    if (response.status === 401 && auth && !options.token) {
      await clearSession("Your session ended. Sign in again.");
    }
    throw new ApiError(response.status, parsed);
  }
  return parsed as T;
}

/** The WebSocket URL of a hub path (`ws://` for `http://`, `wss://` for `https://`). */
export function socketUrl(path: string): string {
  return `${(hub() ?? "").replace(/^http/, "ws")}${path}`;
}

/** Revokes a session on the hub; best effort. */
export async function revoke(token: string): Promise<void> {
  try {
    await request("DELETE", "/v1/auth/sessions/current", { token });
  } catch {
    // Already gone, or the hub is unreachable.
  }
}

export async function signOut(): Promise<void> {
  const current = session();
  await clearSession();
  if (current) await revoke(current.token);
}

/** "Web Owner" for whoever answered an interrupt. */
export function actorName(actor: unknown): string {
  if (actor && typeof actor === "object") {
    const a = actor as Record<string, unknown>;
    for (const key of ["name", "id", "kind"]) if (typeof a[key] === "string") return a[key] as string;
  }
  return "someone else";
}

/** What an answer's failure means to the person (client-api.md §5.4). */
export function answerError(error: unknown): string {
  if (error instanceof ApiError) {
    if (error.status === 409) return `Already answered by ${actorName(error.body.resolved_by)}.`;
    if (error.status === 410) return "This request expired.";
    if (error.status === 404) return "This request no longer exists.";
    return `Could not send (${error.status}). Try again.`;
  }
  return "No connection. Try again.";
}

/** Answers one approval with an option. Resolves to the note to show under it. */
export async function answer(threadId: string, interruptId: string, option: InterruptOption): Promise<string> {
  try {
    await request(
      "POST",
      `/v1/threads/${encodeURIComponent(threadId)}/interrupts/${encodeURIComponent(interruptId)}`,
      { body: { outcome: { type: "selected", option_id: option.option_id } }, key: true },
    );
    return `Sent: ${option.name}`;
  } catch (error) {
    return answerError(error);
  }
}
