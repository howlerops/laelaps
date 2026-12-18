// Ported from web/tests/pwa.spec.js (the page's half): the app's notifications against a live hub,
// with the test playing the page's host (ui/web-host.js answers these calls in a browser; its own
// unit tests are ui/web-host.test.mjs). Enable registers the browser's subscription with the hub,
// a granted permission renews it silently, Turn off and Sign out remove it, and without push the
// app shows no control. Host handlers are headless only: on the terminal host the tests stop at once.
import { expect, open, test } from "nsh/test";
import { api, fromAccountMenu, owner, session, storage, unique } from "./hubapi";

const APP = "../App.tsx";
// The P-256 base point (a valid public key that is nobody's) and a 16-byte auth secret: the hub
// checks both before it stores a subscription.
const P256DH = "BGsX0fLhLEJH-Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU";
const AUTH = "AAECAwQFBgcICQoLDA0ODw";
const fakeSubscription = () => ({ endpoint: `https://push.example.invalid/${unique("sub")}`, keys: { p256dh: P256DH, auth: AUTH } });

type Handlers = Record<string, unknown | ((data: any) => unknown)>;

/** Opens the app signed in with the test playing the page's host; null on a target without host
 * handlers (the terminal host), where push is never offered. */
async function openWithHost(signedIn: any, handlers: Handlers) {
  try {
    return await open(APP, { storage: storage(signedIn), network: "live", host: { handlers } });
  } catch (error: any) {
    if (error?.code === "ERR_NSH_TEST_UNSUPPORTED") return null;
    throw error;
  }
}

/** Whether the hub already knows `endpoint`: a second registration of a known one answers 200. */
async function known(endpoint: string, token: string): Promise<boolean> {
  const reply = await api("POST", "/v1/push/subscriptions", { token, body: { endpoint, keys: { p256dh: P256DH, auth: AUTH } } });
  expect(reply.status === 200 || reply.status === 201).toBe(true);
  return reply.status === 200;
}

/** Waits until the app has sent its subscription to the hub. */
async function registered(app: any) {
  for (let i = 0; i < 150; i++) {
    if ((await app.requests()).some((r: any) => r.method === "POST" && r.url.endsWith("/v1/push/subscriptions"))) return;
    await app.wait(100);
  }
  throw new Error("the app never registered the subscription");
}

test("Enable asks the browser with the hub's key and registers the subscription", async () => {
  const signedIn = await session();
  const subscription = fakeSubscription();
  const served = await api("GET", "/v1/push/vapid-public-key", { token: signedIn.token });
  const app = await openWithHost(signedIn, {
    "push.state": { supported: true, permission: "default", subscription: null },
    "push.session": true,
    "push.enable": (data: any) => ({ supported: true, permission: "granted", subscription, asked: data }),
    "push.disable": { endpoint: null },
  });
  if (!app) return;
  await fromAccountMenu(app, "notifications");
  await app.waitFor("id:notify", { timeout: 15000 });
  await app.press("id:notify");
  await app.waitFor("text:Notifications are on.", { timeout: 15000 });
  await app.waitFor("text:Notifications on");
  const calls = app.host.calls();
  const enable = calls.find((c) => c.name === "push.enable")?.data as any;
  expect(enable.key).toBe(served.body.public_key ?? served.body.key);
  expect(enable.token).toBe(signedIn.token);
  const handover = calls.find((c) => c.name === "push.session")?.data as any;
  expect(handover.token).toBe(signedIn.token);
  expect(handover.hub).toBe(enable.hub);
  expect(await known(subscription.endpoint, signedIn.token)).toBe(true);
});

test("a refused prompt leaves notifications off and registers nothing", async () => {
  const signedIn = await session();
  const subscription = fakeSubscription();
  const app = await openWithHost(signedIn, {
    "push.state": { supported: true, permission: "default", subscription: null },
    "push.session": true,
    "push.enable": { supported: true, permission: "denied", subscription: null },
  });
  if (!app) return;
  await fromAccountMenu(app, "notifications");
  await app.press("id:notify");
  await app.waitFor("text:Notifications are blocked for this site in the browser's settings.", { timeout: 15000 });
  expect((await app.requests()).some((r) => r.method === "POST" && r.url.endsWith("/v1/push/subscriptions"))).toBe(false);
  expect(await known(subscription.endpoint, signedIn.token)).toBe(false);
});

test("a granted permission renews the subscription without a press, and Turn off removes it", async () => {
  const signedIn = await session();
  const subscription = fakeSubscription();
  const app = await openWithHost(signedIn, {
    "push.state": { supported: true, permission: "granted", subscription },
    "push.session": true,
    "push.disable": { endpoint: subscription.endpoint },
  });
  if (!app) return;
  await fromAccountMenu(app, "notifications");
  await app.waitFor("text:Notifications on", { timeout: 15000 });
  await registered(app);
  await app.press("id:notify-off");
  await app.waitFor("text:Notifications are off.", { timeout: 15000 });
  await app.waitFor("id:notify");
  const removal = (await app.requests()).find((r) => r.method === "DELETE" && r.url.endsWith("/v1/push/subscriptions"));
  expect(JSON.parse(removal?.body ?? "{}").endpoint).toBe(subscription.endpoint);
  // Gone from the hub: registering it again is new.
  expect(await known(subscription.endpoint, signedIn.token)).toBe(false);
});

test("Sign out removes the subscription before the session goes", async () => {
  const signedIn = await session();
  const subscription = fakeSubscription();
  const app = await openWithHost(signedIn, {
    "push.state": { supported: true, permission: "granted", subscription },
    "push.session": true,
    "push.disable": { endpoint: subscription.endpoint },
  });
  if (!app) return;
  await fromAccountMenu(app, "notifications");
  await app.waitFor("text:Notifications on", { timeout: 15000 });
  await registered(app);
  await app.press("id:settings-signout");
  await app.waitFor("id:notify", { state: "gone", timeout: 15000 });
  // Sign out shows the sign-in screen first and revokes the session after, so wait for the revoke.
  let requests = await app.requests();
  for (let i = 0; i < 150 && !requests.some((r) => r.method === "DELETE" && r.url.endsWith("/v1/auth/sessions/current")); i++) {
    await app.wait(100);
    requests = await app.requests();
  }
  const removal = requests.findIndex((r) => r.method === "DELETE" && r.url.endsWith("/v1/push/subscriptions"));
  const revoke = requests.findIndex((r) => r.method === "DELETE" && r.url.endsWith("/v1/auth/sessions/current"));
  expect(removal >= 0 && revoke > removal).toBe(true);
  expect(app.host.calls().some((c) => c.name === "push.disable")).toBe(true);
  // The session is revoked, so ask as the owner whether the hub still had it.
  const again = await owner("POST", "/v1/push/subscriptions", { endpoint: subscription.endpoint, keys: { p256dh: P256DH, auth: AUTH } });
  expect(again.status).toBe(201);
  await owner("DELETE", "/v1/push/subscriptions", { endpoint: subscription.endpoint });
});

test("without push, or with it blocked, the app shows no notifications control", async () => {
  const signedIn = await session();
  for (const state of [{ supported: false }, { supported: true, permission: "denied", subscription: null }]) {
    const app = await openWithHost(signedIn, { "push.state": state, "push.session": true });
    if (!app) return;
    await fromAccountMenu(app, "notifications");
    await app.waitFor("id:settings-signout", { timeout: 15000 });
    expect((await app.texts()).some((t) => t.includes("Enable notifications") || t.includes("Notifications on"))).toBe(false);
  }
  // Without a host at all (the terminal and desktop hosts), the same.
  const plain = await open(APP, { storage: storage(signedIn), network: "live" });
  await fromAccountMenu(plain, "notifications");
  await plain.waitFor("id:settings-signout", { timeout: 15000 });
  expect((await plain.texts()).some((t) => t.includes("Enable notifications"))).toBe(false);
});
