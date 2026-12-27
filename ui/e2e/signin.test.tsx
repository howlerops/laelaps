// The email sign-in against a real local hub (dev fixtures on, so the start answer carries the link
// the hub mailed; the mail itself stays in wrangler's local file), and, since that hub has no GitHub
// App configured, no GitHub sign-in offered (M2-003i).
import { expect, open, test } from "nsh/test";
import { api, base, fromAccountMenu, ownerToken, session, signinLink, signinToken, storage, unique } from "./hubapi";
import { env } from "./env.gen";

const APP = "../App.tsx";

test("asking for a link shows check your email, for any address alike", async () => {
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.type("id:email", `${unique("someone")}@example.com`);
  await app.press("id:email-send");
  await app.waitFor("text:Check your email", { timeout: 15000 });
  await app.press("id:email-change");
  await app.waitFor("id:email", { timeout: 15000 });
  // The hub answers the same for an address it does not allow, but mails nothing.
  expect(await signinLink(`${unique("nobody")}@example.com`)).toBe(null);
});

test("without the GitHub App's client id and secret the hub offers email only, and no GitHub button shows", async () => {
  const options = await api("GET", "/v1/auth/options");
  expect(options.status).toBe(200);
  expect(options.body).toEqual({ email: true, github: false, github_off: "not_configured" });
  expect((await api("GET", "/v1/auth/github/authorize?state=x", { redirect: "manual" })).status).toBe(503);
  expect((await api("POST", "/v1/auth/github/token", { body: {} })).status).toBe(503);
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.waitFor("text:Email me a link", { timeout: 15000 });
  await app.waitFor("id:github-signin", { state: "gone", timeout: 1000 });
});

test("a pasted sign-in link signs in as the owner", async () => {
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.type("id:email", env.signinEmail);
  await app.press("id:email-send");
  await app.waitFor("id:signin-sent", { timeout: 15000 });
  const link = await signinLink();
  await app.type("id:signin-link", String(link));
  await app.press("id:signin-link-use");
  await app.waitUntil(() => app.accessibility("id:account")?.label === "Account: UI Owner", { timeout: 15000 });
});

test("a used sign-in link says so", async () => {
  const token = await signinToken();
  expect((await api("POST", "/v1/auth/email/redeem", { body: { token } })).status).toBe(201);
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.type("id:email", env.signinEmail);
  await app.press("id:email-send");
  await app.waitFor("id:signin-sent", { timeout: 15000 });
  await app.type("id:signin-link", `${base}/signin#token=${token}`);
  await app.press("id:signin-link-use");
  await app.waitFor("text:This sign-in link is used or expired. Ask for a new one.", { timeout: 15000 });
});

test("a 401 from any call returns to the sign-in screen", async () => {
  const bogus = { token: "smt_not_a_session", user: { id: "u", display_name: "Nobody" }, org: { id: "o", name: "Nowhere" } };
  const app = await open(APP, { storage: storage(bogus), network: "live" });
  await app.waitFor("text:Your session ended. Sign in again.", { timeout: 15000 });
  await app.waitFor("text:Email me a link");
});

test("sign out clears the session and revokes it on the hub", async () => {
  const signedIn = await session();
  expect((await api("GET", "/v1/machines", { token: signedIn.token })).status).toBe(200);
  const app = await open(APP, { storage: storage(signedIn), network: "live" });
  await app.waitUntil(() => app.accessibility("id:account")?.label === "Account: UI Owner", { timeout: 15000 });
  await fromAccountMenu(app, "signout");
  await app.waitFor("text:Email me a link");
  for (let i = 0; i < 20; i += 1) {
    if ((await api("GET", "/v1/machines", { token: signedIn.token })).status === 401) return;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error("the session still works after sign out");
});

test("a link's code is not taken without typing it, and a wrong one is refused", async () => {
  const start = await api("POST", "/v1/devices/code", { body: {} });
  expect(start.status).toBe(200);
  const app = await open(APP, { storage: storage(await session()), network: "live" });
  await app.waitFor("id:computer-open", { timeout: 15000 });
  await app.press("id:computer-open");
  await app.press("id:computer-add");
  await app.waitFor("id:device-approve", { state: "gone", timeout: 1000 });
  await app.type("id:device-code", "ZZZZ-ZZZZ");
  await app.press("id:device-check");
  await app.waitFor("text:No computer is waiting with that code (unknown, expired or already answered).", { timeout: 15000 });
  await app.waitFor("id:device-approve", { state: "gone", timeout: 1000 });
});

test("a computer's sm login code is approved from the signed-in app", async () => {
  const start = await api("POST", "/v1/devices/code", { body: {} });
  expect(start.status).toBe(200);
  const app = await open(APP, { storage: storage(await session()), network: "live" });
  await app.waitFor("id:computer-open", { timeout: 15000 });
  await app.press("id:computer-open");
  await app.press("id:computer-add");
  await app.type("id:device-code", start.body.user_code);
  await app.press("id:device-check");
  // Before Approve, the app shows when the request came (the local hub has no Cloudflare IP).
  await app.waitFor("id:device-origin", { timeout: 15000 });
  // The origin panel names the code, when it was asked for, the country and the IP.
  const texts = await app.texts();
  expect(texts).toContain(start.body.user_code);
  expect(texts).toContain("Country");
  expect(texts).toContain("IP");
  const name = unique("approved");
  await app.type("id:device-name", name);
  await app.press("id:device-approve");
  await app.waitFor(`text:Approved. Two steps are left on ${name}: answer y to join, then run this and leave it open:`, { timeout: 15000 });
  const granted = await api("POST", "/v1/devices/token", { body: { device_code: start.body.device_code } });
  expect(granted.status).toBe(200);
  expect(typeof granted.body.credential).toBe("string");
  const listed = await api("GET", "/v1/machines", { token: ownerToken });
  expect(listed.body.machines.some((m: any) => m.name === name)).toBe(true);
});
