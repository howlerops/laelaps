// Borrowed ChatGPT sign-ins (M4-009b, docs/ops/agents-in-workspaces.md). A workspace made with
// `login_from` borrows its source's ChatGPT session: Codex, oh-my-pi and Teumi in the copy hold
// the session's access token and, for a refresh token, a placeholder naming the source
// (`laelaps-borrowed:<source workspace id>`). OpenAI rotates refresh tokens on every use, so only
// one place may ever refresh: the source's Workspace DO.
//
// - In the copy, the outbound handler (outbound.ts) hands a refresh that carries the placeholder
//   (`POST https://auth.openai.com/oauth/token`) to the source's DO (`borrowRefresh`), and refuses
//   (400) the placeholder anywhere else, so it never reaches OpenAI or any other host.
// - In the source, `WorkspaceCore.borrowRefresh` serializes refreshes, answers from a short cache,
//   and otherwise refreshes against OpenAI with the real token read from its own container,
//   writing the rotated tokens back there before it answers with the placeholder again.
//
// This module holds the pure parts: reading and rewriting a refresh body, making an answer safe
// for a copy, and asking the hub whether a copy may borrow (and to wake the source).

import { BORROW_PREFIX, OBJECT_NAME } from "./types";

/** The placeholder refresh token of a copy of `sourceId` (a workspace id, not a DO name). */
export function placeholderOf(sourceId: string): string {
  return `${BORROW_PREFIX}${sourceId}`;
}

/** The workspace id in a DO name (`<org>:<workspace>`), or null. */
export function workspaceIdOf(name: string): string | null {
  const m = OBJECT_NAME.exec(name);
  return m ? name.slice((m[1] as string).length + 1) : null;
}

/** The org in a DO name, or null. */
export function orgOf(name: string): string | null {
  return OBJECT_NAME.exec(name)?.[1] ?? null;
}

type Encoding = "json" | "form";

function encodingOf(contentType: string): Encoding {
  return /\bjson\b/i.test(contentType) ? "json" : "form";
}

/** The fields of a token request body (JSON, as Codex sends it, or form-encoded, as omp and Teumi do). */
export function readTokenBody(body: string, contentType: string): Record<string, string> | null {
  if (encodingOf(contentType) === "json") {
    let value: unknown;
    try {
      value = JSON.parse(body);
    } catch {
      return null;
    }
    if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(value)) if (typeof v === "string") out[k] = v;
    return out;
  }
  const out: Record<string, string> = {};
  for (const [k, v] of new URLSearchParams(body)) out[k] = v;
  return out;
}

/** The same body, in the same encoding, with `refresh_token` set to `token`. */
export function withRefreshToken(body: string, contentType: string, token: string): string | null {
  if (encodingOf(contentType) === "json") {
    let value: unknown;
    try {
      value = JSON.parse(body);
    } catch {
      return null;
    }
    if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
    return JSON.stringify({ ...(value as Record<string, unknown>), refresh_token: token });
  }
  const params = new URLSearchParams(body);
  params.set("refresh_token", token);
  return params.toString();
}

/** A JWT's `exp` in ms, unverified, or null. */
export function jwtExpMs(jwt: unknown): number | null {
  if (typeof jwt !== "string") return null;
  const part = jwt.split(".")[1];
  if (!part) return null;
  try {
    const b64 = part.replace(/-/g, "+").replace(/_/g, "/");
    const json: unknown = JSON.parse(atob(b64 + "=".repeat((4 - (b64.length % 4)) % 4)));
    const exp = (json as { exp?: unknown } | null)?.exp;
    return typeof exp === "number" && Number.isFinite(exp) ? exp * 1000 : null;
  } catch {
    return null;
  }
}

/**
 * When the access token of a refresh answer stops working (ms): its JWT `exp`, else `expires_in`
 * from `now`; null when neither is there.
 */
export function answerExpiry(answer: Record<string, unknown>, now: number): number | null {
  const fromJwt = jwtExpMs(answer["access_token"]);
  if (fromJwt !== null) return fromJwt;
  const s = answer["expires_in"];
  return typeof s === "number" && Number.isFinite(s) && s > 0 ? now + s * 1000 : null;
}

const TOKENISH = /token|secret|code|key|assertion/i;

/**
 * An OpenAI error answer with every field that could hold a credential removed (any key naming a
 * token, secret, code, key or assertion, at any depth), and any string holding `secret` dropped.
 * What is left (`error`, `error_description`, `message`, ...) tells the agent why.
 */
export function stripTokens(value: unknown, secret: string): unknown {
  if (typeof value === "string") return secret !== "" && value.includes(secret) ? undefined : value;
  if (Array.isArray(value)) return value.map((v) => stripTokens(v, secret)).filter((v) => v !== undefined);
  if (typeof value !== "object" || value === null) return value;
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(value)) {
    // OpenAI's error code (`error.code`, e.g. `refresh_token_reused`) is how an agent tells why: keep it.
    if (TOKENISH.test(k) && !(k === "code" && typeof v === "string" && /^[a-z_]{1,64}$/.test(v))) continue;
    const s = stripTokens(v, secret);
    if (s !== undefined) out[k] = s;
  }
  return out;
}

/** An answer from Laelaps itself (not OpenAI), in the token endpoint's error shape. */
export function refusal(status: number, message: string): { status: number; body: string; contentType: string } {
  return {
    status,
    body: JSON.stringify({ error: "laelaps_borrow_refused", error_description: message }),
    contentType: "application/json",
  };
}

/** The hub's answer to a borrow check. */
export type BorrowCheck = { ok: true } | { ok: false; status: number; message: string };

/**
 * Asks the hub (the A2A Worker, through this Worker's `A2A` service binding) whether `copy` may
 * borrow `source`'s ChatGPT session now: the copy was made from the source (`login_from`), both
 * are the same person's, the copy is active and the source not archived. With `wake`, the hub also
 * wakes the source if it is asleep. `POST /internal/workspaces/{source}/borrow`
 * `{org_id, copy, wake}`; ids only.
 */
export async function askBorrow(
  a2a: Pick<Fetcher, "fetch"> | undefined,
  source: string | undefined,
  copy: string,
  wake: boolean,
): Promise<BorrowCheck> {
  const org = source ? orgOf(source) : null;
  const sourceId = source ? workspaceIdOf(source) : null;
  const copyId = workspaceIdOf(copy);
  if (!a2a || !org || !sourceId || !copyId || orgOf(copy) !== org) {
    return { ok: false, status: 503, message: "this workspace cannot check who may borrow its ChatGPT sign-in" };
  }
  try {
    const response = await a2a.fetch(`https://a2a.internal/internal/workspaces/${encodeURIComponent(sourceId)}/borrow`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({ org_id: org, copy: copyId, wake }),
    });
    if (response.ok) return { ok: true };
    let message = "the hub refused the borrowed sign-in";
    try {
      const body: unknown = await response.json();
      const m = (body as { message?: unknown } | null)?.message;
      if (typeof m === "string" && m.length <= 512) message = m;
    } catch {
      // keep the generic message
    }
    const status = [400, 403, 404, 409].includes(response.status) ? response.status : 503;
    return { ok: false, status, message };
  } catch {
    return { ok: false, status: 503, message: "the hub could not be asked about the borrowed sign-in" };
  }
}
