// What the page's address asks the app to show (M7-009b7). The hub serves the app at `/`, so the
// links it and `sm` hand out land on the app: a sign-in link, the device sign-in page, a thread (the
// hub sends `/t/<id>`, a notification's link, to `/#/t/<id>`) and the members page. The GitHub
// return (`/#/auth/github?...`) is github.ts's. Anyone can make such a link, so this only names a
// screen: a sign-in link still needs the person's confirm, and a thread still needs a session.

export type Target =
  | { kind: "link"; code: string }
  | { kind: "device" }
  | { kind: "thread"; id: string }
  | { kind: "members" };

const ID = /^[A-Za-z0-9_.-]{1,128}$/;
const CODE = /^[A-Za-z0-9_-]{8,256}$/;

/** The screen `address` (the page's, `https://hub/...`) names, or null for none. */
export function addressTarget(address: string | null): Target | null {
  if (!address || !/^https?:\/\//.test(address)) return null;
  let url: URL;
  try {
    url = new URL(address);
  } catch {
    return null;
  }
  const path = url.pathname.replace(/\/+$/, "") || "/";
  if (path === "/pair") {
    const code = url.searchParams.get("code") ?? "";
    return CODE.test(code) ? { kind: "link", code } : null;
  }
  if (path === "/pair/device") return { kind: "device" };
  if (path !== "/") return null;
  const hash = url.hash;
  if (hash === "#/members") return { kind: "members" };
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
