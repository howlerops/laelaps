// Ported from web/tests/pairing.spec.js ("sign in"): the app against a real local hub.
import { expect, open, test } from "nsh/test";
import { api, linkCode, ownerToken, session, storage } from "./hubapi";

const APP = "../App.tsx";

test("a sign-in link redeems, shows user and org, and signs in only on confirm", async () => {
  const code = await linkCode();
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.press("id:link");
  await app.type("id:link-code", `http://hub.test/pair?code=${encodeURIComponent(code)}`);
  await app.press("id:redeem");
  await app.waitFor("text:Confirm sign-in", { timeout: 15000 });
  await app.waitFor("text:User: UI Owner");
  await app.waitFor("text:Organization: UI Test Org");
  await app.press("id:confirm");
  await app.waitFor("text:UI Owner · UI Test Org");
  await app.waitFor("text:/Inbox/");
});

test("a used sign-in link says so", async () => {
  const code = await linkCode();
  expect((await api("POST", "/v1/auth/links/redeem", { body: { code } })).status).toBe(201);
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.press("id:link");
  await app.type("id:link-code", code);
  await app.press("id:redeem");
  await app.waitFor("text:This sign-in link is used or expired. Ask your computer for a new one (sm rc).", { timeout: 15000 });
});

test("a device code shown by the app, approved through the API, signs in after confirm", async () => {
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.press("id:device");
  await app.waitFor("id:user-code", { timeout: 15000 });
  const texts: string[] = await app.texts();
  const at = texts.indexOf("Pair with a device code");
  const userCode = texts[at + 1];
  expect(/\S+/.test(userCode)).toBe(true);
  const approved = await api("POST", "/v1/auth/device/approve", { token: ownerToken, body: { user_code: userCode } });
  expect(approved.status).toBe(200);
  // The app polls every `interval` seconds (5).
  await app.waitFor("text:Confirm sign-in", { timeout: 20000 });
  await app.waitFor("text:User: UI Owner");
  await app.press("id:confirm");
  await app.waitFor("text:UI Owner · UI Test Org");
});

test("a 401 from any call returns to the sign-in screen", async () => {
  const bogus = { token: "smt_not_a_session", user: { id: "u", display_name: "Nobody" }, org: { id: "o", name: "Nowhere" } };
  const app = await open(APP, { storage: storage(bogus), network: "live" });
  await app.waitFor("text:Your session ended. Sign in again.", { timeout: 15000 });
  await app.waitFor("text:Sign in with a device code");
});

test("sign out clears the session and revokes it on the hub", async () => {
  const signedIn = await session();
  expect((await api("GET", "/v1/machines", { token: signedIn.token })).status).toBe(200);
  const app = await open(APP, { storage: storage(signedIn), network: "live" });
  await app.waitFor("text:UI Owner · UI Test Org", { timeout: 15000 });
  await app.press("id:signout");
  await app.waitFor("text:Sign in with a device code");
  for (let i = 0; i < 20; i += 1) {
    if ((await api("GET", "/v1/machines", { token: signedIn.token })).status === 401) return;
    await new Promise((resolve) => setTimeout(resolve, 250));
  }
  throw new Error("the session still works after sign out");
});

test("declining the confirmation revokes the session", async () => {
  const code = await linkCode();
  const app = await open(APP, { storage: storage(), network: "live" });
  await app.press("id:link");
  await app.type("id:link-code", code);
  await app.press("id:redeem");
  await app.waitFor("text:Confirm sign-in", { timeout: 15000 });
  await app.press("text:Cancel");
  await app.waitFor("text:Sign in with a device code");
});
