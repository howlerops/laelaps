// What the page's address asks the app to show (M7-009b7). The hub serves the app at `/`, so the
// links it and `sm` hand out land on the app: the email sign-in link (`/signin#token=…`), the page
// where `sm login` sends you to approve a computer (`/device?user_code=…`), a thread (the hub sends
// `/t/<id>`, a notification's link, to `/#/t/<id>`), the members page and the hub's return from GitHub
// (`/#/auth/github?…`, M2-003i). Anyone can make such a link, so this only names a screen: a sign-in
// token is checked by the hub, a GitHub return counts only with the state and verifier this app kept
// when it started (ui/github.ts), a computer is approved only when the signed-in person types its
// code, checks where it came from and presses Approve, and a thread still needs a session.

export type Target =
  | { kind: "signin"; token: string | null }
  | { kind: "device"; code: string }
  | { kind: "thread"; id: string }
  | { kind: "members" }
  | { kind: "repos" }
  | { kind: "github"; params: string };

/** Where a GitHub sign-in that began in the Mac or phone app comes back to (the hub's `APP_CALLBACK`). */
export const APP_GITHUB = "dev.howlerops.laelaps://auth/github";
const ID = /^[A-Za-z0-9_.-]{1,128}$/;
const TOKEN = /^sml_[0-9a-f]{64}$/;
const USER_CODE = /^[A-Za-z0-9-]{1,16}$/;

/** The sign-in token in a pasted link (`…/signin#token=sml_…`), or a pasted token itself. */
export function signinToken(text: string): string | null {
  const trimmed = text.trim();
  const match = /[#?&]token=([^&#\s]+)/.exec(trimmed);
  const token = match ? match[1] : trimmed;
  return TOKEN.test(token) ? token : null;
}

/** The screen `address` (the page's, `https://hub/...`) names, or null for none. */
export function addressTarget(address: string | null): Target | null {
  // A link any page can open, so nothing but GitHub's answer: that counts only where it was asked for.
  if (address?.startsWith(`${APP_GITHUB}?`)) return { kind: "github", params: address.slice(APP_GITHUB.length + 1) };
  if (!address || !/^https?:\/\//.test(address)) return null;
  let url: URL;
  try {
    url = new URL(address);
  } catch {
    return null;
  }
  const path = url.pathname.replace(/\/+$/, "") || "/";
  if (path === "/signin") {
    // The token is in the fragment, so the browser never sent it to the hub. A malformed one is
    // still a sign-in address (null token), so the app clears it from the address bar too.
    return { kind: "signin", token: signinToken(url.hash) };
  }
  if (path === "/device") {
    const code = url.searchParams.get("user_code") ?? "";
    return { kind: "device", code: USER_CODE.test(code) ? code : "" };
  }
  if (path !== "/") return null;
  const hash = url.hash;
  if (hash === "#/members") return { kind: "members" };
  if (hash === "#/repos") return { kind: "repos" };
  if (hash.startsWith("#/auth/github?")) return { kind: "github", params: hash.slice("#/auth/github?".length) };
  const thread = /^#\/t\/([^/?#]+)$/.exec(hash);
  if (thread) {
    let id = "";
    try {
      id = decodeURIComponent(thread[1]);
    } catch {
      return null;
    }
    return ID.test(id) ? { kind: "thread", id } : null;
  }
  return null;
}
