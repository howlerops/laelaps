// Sign in with GitHub (M2-003i; client-api.md §5.9, the hub's flow in crates/hub/src/auth/github.rs),
// with PKCE S256, on the hub's own web page and in the Mac and phone apps (GitHub's answer comes back
// to those two addresses only). In an app the browser does the signing in, and opens the app again:
//
//   start:   a fresh verifier and state are kept in the app's storage (one pending sign-in or
//            link, single use, 10 minutes), then the page goes, in this tab, to the hub's authorize
//            route; for a link from Settings or New task, to the GitHub address
//            `POST /v1/auth/github/link` answers (with `select_account` for "Use another account",
//            M6-001c: GitHub's account picker). The page's host module does the going (`nav.go`,
//            ui/web-host.js). A link from New task notes that in the pending record, so the
//            return goes back there.
//   return:  the hub sends the page back to `/#/auth/github?code=&state=` (`&intent=link` for a
//            link) or `?error=&state=`.
//   finish:  the code and the verifier are traded (`POST /v1/auth/github/token`): a session for a
//            sign-in, the link for a link (with the session that started it).
//
// The verifier is never in a URL: only in storage and in that one POST body.

import { host, openUrl, platform, signal, Storage, UrlScheme } from "nsh";
import { APP_GITHUB } from "./address";
import { ApiError, pageOrigin, request, type Session } from "./hub";

const PENDING_KEY = "laelaps.github.pending";
const PENDING_TTL_MS = 10 * 60 * 1000;
const CALLBACK_PATH = "/auth/github/callback";

/** Where a link's return goes back to: Settings unless it started on New task. */
export type LinkBack = "settings" | "new-workspace" | "setup" | "computer";
const BACKS: LinkBack[] = ["new-workspace", "setup", "computer"];
type Pending = { verifier: string; state: string; redirect_uri: string; hub: string; link: boolean; at: number; back?: LinkBack };
/** How a link starts: GitHub's account picker first (another account), and where to come back. */
export type LinkOptions = { selectAccount?: boolean; back?: LinkBack };
/** `github_off` says why GitHub is not offered here: the hub has no GitHub App client id and secret
 * (`not_configured`), or this is not the hub's public address (`other_address`, with `github_url`
 * where it is on). `unreachable`: the options did not come back. */
export type Options = { email: boolean; github: boolean; github_off?: "not_configured" | "secret_blank" | "other_address" | "unreachable"; github_url?: string };

/** What the last link from Settings came to, shown there. */
export const githubNote = signal("");

export class GithubError extends Error {
  code: string;
  constructor(code: string) {
    super(code);
    this.code = code;
  }
}

/** What a failed GitHub sign-in or link means to the person. */
export function githubFailure(error: unknown): string {
  const code = error instanceof GithubError ? error.code : error instanceof ApiError ? (error.status === 409 ? "already_linked" : error.status === 429 ? "busy" : "grant") : "network";
  if (code === "access_denied") return "This GitHub account has no access here. If somebody invited you, ask which GitHub account they invited. If you signed in by email before, do that, then link GitHub in Settings.";
  if (code === "already_linked") return "That GitHub account is already linked to another member.";
  if (code === "state") return "That GitHub sign-in was not started here, or it expired. Try again.";
  if (code === "open") return "GitHub sign-in could not be opened here.";
  if (code === "busy") return "Too many tries. Wait a minute, then try again.";
  if (code === "network") return "Can't reach Laelaps right now. Try again.";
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

/** The apps that the system opens by their own address. */
const inApp = () => platform.os === "macos" || platform.os === "ios" || platform.os === "android";

/** Whether GitHub can be offered here: the web page the hub itself serves, or an app. */
export function githubHere(base: string | null): boolean {
  if (!base) return false;
  if (inApp()) return true;
  if (platform.os !== "web") return false;
  try {
    return host.available() && pageOrigin(UrlScheme.url()) === base;
  } catch {
    return false;
  }
}

/** The sign-ins the hub offers (`GET /v1/auth/options`); an older hub without it: email only. */
export async function signInOptions(): Promise<Options> {
  try {
    const options = await request<Partial<Options>>("GET", "/v1/auth/options", { auth: false });
    const github = options.github === true;
    const off = github ? undefined : options.github_off === "not_configured" || options.github_off === "secret_blank" || options.github_off === "other_address" ? options.github_off : undefined;
    const url = off === "other_address" && typeof options.github_url === "string" && /^https:\/\/[^/?#\s]+$/.test(options.github_url) ? options.github_url : undefined;
    return { email: options.email !== false, github, ...(off ? { github_off: off } : {}), ...(url ? { github_url: url } : {}) };
  } catch {
    return { email: true, github: false, github_off: "unreachable" };
  }
}

/** What the sign-in page says where GitHub is not offered, or "" to say nothing. */
export function githubOffNote(options: Options): string {
  if (options.github) return "";
  if (options.github_off === "other_address" && options.github_url) return `GitHub sign-in is on ${options.github_url.replace(/^https:\/\//, "")}.`;
  if (options.github_off === "not_configured") return "GitHub sign-in is not set up on this hub.";
  if (options.github_off === "secret_blank") return "GitHub sign-in is set up on this hub, but its client ID or secret was saved empty.";
  if (options.github_off === "unreachable") return "Could not check for GitHub sign-in. Reload to try again.";
  return "";
}

/** Keeps a fresh verifier and state, then sends the page to GitHub (through the hub). */
export async function startGithub(base: string, link = false, options: LinkOptions = {}): Promise<void> {
  if (!githubHere(base)) throw new GithubError("open");
  const verifier = randomToken(32);
  const state = randomToken(16);
  const redirect_uri = inApp() ? APP_GITHUB : `${base}${CALLBACK_PATH}`;
  const params = { redirect_uri, code_challenge: await challengeOf(verifier), code_challenge_method: "S256", state };
  let url: string;
  if (link) {
    const body = options.selectAccount ? { ...params, select_account: true } : params;
    const answer = await request<{ url: string }>("POST", "/v1/auth/github/link", { body });
    url = answer.url;
  } else {
    url = `${base}/v1/auth/github/authorize?${new URLSearchParams(params)}`;
  }
  const pending: Pending = { verifier, state, redirect_uri, hub: base, link, at: Date.now(), ...(link && options.back && BACKS.includes(options.back) ? { back: options.back } : {}) };
  await Storage.setItem(PENDING_KEY, JSON.stringify(pending));
  const went = inApp()
    ? await openUrl(url).then(
        (said) => said.opened,
        () => false,
      )
    : (await host.call("nav.go", { url })) === true;
  if (!went) {
    await Storage.removeItem(PENDING_KEY);
    throw new GithubError("open");
  }
}

/** The result's parameters when `url` is the hub's return to this app, else null. */
export function githubReturn(url: string | null): URLSearchParams | null {
  const web = /^https?:\/\/[^/?#]+\/#\/auth\/github\?(.*)$/.exec(url ?? "");
  return web ? new URLSearchParams(web[1]) : null;
}

/** Reads and removes the pending start (single use, whatever happens next). */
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

export type Finished = { session: Session } | { linked: string; back: LinkBack };

/** Trades the returned code and the kept verifier: a session for a sign-in, the link for a link. */
export async function finishGithub(params: URLSearchParams, base: string): Promise<Finished> {
  const pending = await takePending();
  const state = params.get("state");
  if (!pending || !state || state !== pending.state || pending.hub !== base) throw new GithubError("state");
  const error = params.get("error");
  if (error) throw new GithubError(error);
  const code = params.get("code");
  if (!code || (params.get("intent") === "link") !== pending.link) throw new GithubError("error");
  const body = { code, code_verifier: pending.verifier, redirect_uri: pending.redirect_uri };
  if (pending.link) {
    const answer = await request<{ github_login: string }>("POST", "/v1/auth/github/token", { body });
    return { linked: answer.github_login, back: pending.back && BACKS.includes(pending.back) ? pending.back : "settings" };
  }
  return { session: await request<Session>("POST", "/v1/auth/github/token", { body, auth: false }) };
}
