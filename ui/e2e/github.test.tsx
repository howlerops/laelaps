// Ported from web/tests/signin_github.spec.js: "Sign in with GitHub" against the local hub and its
// mock GitHub. The test plays the browser: it follows the authorize redirect, answers the hub's
// callback with the mock's code for the chosen account, and hands the app the link the hub sent
// back (the app's own scheme, as a device's system does).
import { expect, open, test } from "nsh/test";
import { api, owner, storage, unique } from "./hubapi";

const APP = "../App.tsx";
const SCHEME = "dev.howlerops.spritemachine:/auth/github";

/** The browser's part: authorize -> (mock GitHub, played here) -> callback; the hub's last redirect.
 * Null with `--target web`: a page's fetch follows redirects itself and never shows one, so there the
 * test stops after the authorize request the app opened; the headless run covers the rest. */
async function browser(authorize: string, account: { login: string; id: number } | null): Promise<string | null> {
  const path = authorize.slice(authorize.indexOf("/v1/"));
  const first = await api("GET", path, { redirect: "manual" });
  if (first.status === 0 && /redirect is only followed by the browser/.test(String(first.body))) return null;
  expect(first.status).toBe(302);
  const hubState = new URL(first.location!).searchParams.get("state")!;
  const code = account ? `ghcode.${account.login}.${account.id}` : "no-such-code";
  const back = await api("GET", `/auth/github/callback?${new URLSearchParams({ code, state: hubState })}`, { redirect: "manual" });
  expect(back.status).toBe(302);
  return back.location!;
}

/** Hands the app the link the system would (`openWithUrl`). nsh can do that headless only for now
 * (`--target tui` rejects with ERR_NSH_TEST_UNSUPPORTED): there the test stops after the parts the
 * host can run (the authorize request and the hub's redirect); the headless run covers the rest. */
async function deliver(app: Awaited<ReturnType<typeof open>>, url: string): Promise<boolean> {
  try {
    await app.openWithUrl(url);
    return true;
  } catch (error) {
    if ((error as { code?: string }).code === "ERR_NSH_TEST_UNSUPPORTED") return false;
    throw error;
  }
}

const account = (prefix: string) => ({ login: unique(prefix).toLowerCase(), id: 2_000_000 + Math.floor(Math.random() * 900_000_000) });

async function start() {
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.press("id:github");
  await app.waitFor("text:/^Finish signing in with GitHub/", { timeout: 15000 });
  const opened = app.openedUrls();
  expect(opened.length).toBe(1);
  const url = new URL(opened[0]);
  expect(url.pathname).toBe("/v1/auth/github/authorize");
  expect(url.searchParams.get("redirect_uri")).toBe(SCHEME);
  expect(url.searchParams.get("code_challenge_method")).toBe("S256");
  expect(url.searchParams.get("code_challenge")).toMatch(/^[A-Za-z0-9_-]{43}$/);
  expect(opened[0]).not.toMatch(/verifier/);
  return { app, authorize: opened[0], state: url.searchParams.get("state")! };
}

test("an invited account signs in through GitHub and confirms; the session works", async () => {
  const who = account("ui-gh");
  expect((await owner("POST", "/v1/invites", { github_login: who.login, role: "member" })).status).toBe(201);
  const { app, authorize, state } = await start();
  const returned = await browser(authorize, who);
  if (returned === null) return;
  expect(returned.startsWith(`${SCHEME}?`)).toBe(true);
  expect(new URLSearchParams(returned.split("?")[1]).get("state")).toBe(state);
  if (!(await deliver(app, returned))) return;
  await app.waitFor("text:Confirm sign-in", { timeout: 15000 });
  await app.waitFor("text:Role: member", { timeout: 15000 });
  await app.press("id:confirm");
  await app.waitFor(`text:${who.login} · UI Test Org`, { timeout: 15000 });
  await app.waitFor("text:Nothing needs you.", { timeout: 15000 });
});

test("an account with no invite is turned away with no session", async () => {
  const { app, authorize } = await start();
  const returned = await browser(authorize, account("ui-nogh"));
  if (returned === null) return;
  expect(new URLSearchParams(returned.split("?")[1]).get("error")).toBe("access_denied");
  if (!(await deliver(app, returned))) return;
  await app.waitFor("text:/no access/", { timeout: 15000 });
  await app.waitFor("id:github", { timeout: 15000 });
});

test("a return with another state, or a second return, trades nothing", async () => {
  const who = account("ui-ghst");
  expect((await owner("POST", "/v1/invites", { github_login: who.login, role: "viewer" })).status).toBe(201);
  const { app, authorize } = await start();
  const returned = await browser(authorize, who);
  if (returned === null) return;
  const params = new URLSearchParams(returned.split("?")[1]);
  params.set("state", "someone-elses-state");
  if (!(await deliver(app, `${SCHEME}?${params}`))) return;
  await app.waitFor("text:/not started here/", { timeout: 15000 });
  // The pending sign-in was burned by the bad return: the real one is refused too.
  await deliver(app, returned);
  await app.waitFor("text:/not started here/", { timeout: 15000 });
  await app.waitFor("text:Confirm sign-in", { state: "gone", timeout: 1000 });
  // The hub's code was never traded, so it is still unused for its verifier: nobody but the app
  // holds that, and the app dropped it.
  const traded = await api("POST", "/v1/auth/github/token", {
    body: { code: new URLSearchParams(returned.split("?")[1]).get("code"), code_verifier: "x".repeat(43), redirect_uri: SCHEME },
  });
  expect(traded.status).toBe(400);
});
