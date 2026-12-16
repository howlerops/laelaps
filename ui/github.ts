// Sign in with GitHub (client-api.md §5.9, the hub's flow in crates/hub/src/auth/github.rs), as
// web/src/pairing.js does for the web page, with PKCE S256:
//
//   start:    a fresh verifier and state are kept in the app's storage (one pending sign-in, single
//             use, 10 minutes), and the browser opens the hub's authorize route.
//   return:   the hub sends the result to the app. On the web (the app at /, M7-009b7) it is the
//             page's address `/#/auth/github?code=&state=`; on a device it is a link of the app's own
//             scheme, `dev.howlerops.spritemachine:/auth/github?code=&state=` (nsh.json `schemes`).
//   complete: the code and the verifier are traded for a session (POST /v1/auth/github/token).
//
// The verifier is never in a URL: only in storage and in that one POST body. Storage, not memory,
// because on the web the return is a new tab (`openUrl` opens one) of the same origin.

import { openUrl, platform, Storage } from "nsh";
import { ApiError, pageOrigin, request, type Session } from "./hub";

export const APP_REDIRECT = "dev.howlerops.spritemachine:/auth/github";
const PENDING_KEY = "sm.github.pending";
const PENDING_TTL_MS = 10 * 60 * 1000;

type Pending = { verifier: string; state: string; redirect_uri: string; hub: string; at: number };

export class GithubError extends Error {
  code: string;
  constructor(code: string) {
    super(code);
    this.code = code;
  }
}

/** The text the sign-in screen shows for a failed GitHub sign-in. */
export function githubFailure(error: unknown): string {
  const code = error instanceof GithubError ? error.code : error instanceof ApiError ? "grant" : "network";
  if (code === "access_denied" || code === "grant") return "This GitHub account has no access. Ask an admin to invite your GitHub login.";
  if (code === "state") return "That GitHub sign-in was not started here, or it expired. Try again.";
  if (code === "open") return "Could not open the browser for GitHub. Try again.";
  if (code === "network") return "Could not reach the hub. Try again.";
  return "The GitHub sign-in did not complete. Try again.";
}

function base64url(bytes: Uint8Array): string {
  let text = "";
  for (const byte of bytes) text += String.fromCharCode(byte);
  return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

function randomToken(size: number): string {
  const bytes = new Uint8Array(size);
  crypto.getRandomValues(bytes);
  return base64url(bytes);
}

export async function challengeOf(verifier: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(verifier));
  return base64url(new Uint8Array(digest));
}

/** Where the hub sends the result: the app's page on the web (the page the hub served), its scheme
 * elsewhere. */
export function redirectFor(base: string, page: string | null): string {
  return platform.os === "web" && pageOrigin(page) === base ? `${base}/auth/github/callback` : APP_REDIRECT;
}

/** Keeps a fresh verifier and state, then opens the hub's authorize route in the browser. */
export async function startGithubSignIn(base: string, page: string | null): Promise<string> {
  const verifier = randomToken(32);
  const state = randomToken(16);
  const redirect_uri = redirectFor(base, page);
  const pending: Pending = { verifier, state, redirect_uri, hub: base, at: Date.now() };
  await Storage.setItem(PENDING_KEY, JSON.stringify(pending));
  const query = new URLSearchParams({
    redirect_uri,
    code_challenge: await challengeOf(verifier),
    code_challenge_method: "S256",
    state,
  });
  const url = `${base}/v1/auth/github/authorize?${query}`;
  const { opened } = await openUrl(url);
  if (!opened) {
    await Storage.removeItem(PENDING_KEY);
    throw new GithubError("open");
  }
  return url;
}

/** The result's parameters when `url` is the hub's return to this app, else null. */
export function githubReturn(url: string | null): URLSearchParams | null {
  if (!url) return null;
  const web = /^https?:\/\/[^/?#]+\/#\/auth\/github\?(.*)$/.exec(url);
  if (web) return new URLSearchParams(web[1]);
  if (url.startsWith(`${APP_REDIRECT}?`)) return new URLSearchParams(url.slice(APP_REDIRECT.length + 1));
  return null;
}

/** Reads and removes the pending sign-in (single use, whatever happens next). */
async function takePending(): Promise<Pending | null> {
  const raw = await Storage.getItem(PENDING_KEY);
  await Storage.removeItem(PENDING_KEY);
  try {
    const pending = JSON.parse(raw ?? "null") as Pending | null;
    if (!pending || typeof pending.verifier !== "string" || typeof pending.state !== "string") return null;
    return Date.now() - pending.at <= PENDING_TTL_MS ? pending : null;
  } catch {
    return null;
  }
}

/** Trades the returned code and the kept verifier for a session (not stored: the person confirms). */
export async function completeGithubSignIn(params: URLSearchParams, base: string): Promise<Session> {
  const pending = await takePending();
  const state = params.get("state");
  if (!pending || !state || state !== pending.state || pending.hub !== base) throw new GithubError("state");
  const error = params.get("error");
  if (error) throw new GithubError(error);
  const code = params.get("code");
  if (!code) throw new GithubError("error");
  return request<Session>("POST", "/v1/auth/github/token", {
    body: { code, code_verifier: pending.verifier, redirect_uri: pending.redirect_uri },
    auth: false,
  });
}
