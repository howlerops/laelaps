// Unit tests of ui/web-host.js (the page's host module, M7-009b6) on fake browser objects:
// `node --test ui/web-host.test.mjs`. The real browser APIs (a push service, a permission prompt)
// cannot run headless; the app's half is tested against a live hub in ui/e2e/push.test.tsx.
import assert from "node:assert/strict";
import { test } from "node:test";
import { createHost } from "./web-host.js";

const ORIGIN = "https://hub.example";
const KEY = "BGsX0fLhLEJH-Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU";

function fakeIndexedDB() {
  const stores = new Map();
  return {
    stores,
    open(name) {
      const request = {};
      setTimeout(() => {
        const fresh = !stores.has(name);
        if (fresh) stores.set(name, new Map());
        const kv = stores.get(name);
        request.result = {
          createObjectStore: () => kv,
          transaction() {
            const tx = {
              objectStore: () => ({ put: (value, key) => kv.set(key, value), delete: (key) => kv.delete(key) }),
            };
            setTimeout(() => tx.oncomplete && tx.oncomplete());
            return tx;
          },
          close() {},
        };
        if (fresh && request.onupgradeneeded) request.onupgradeneeded();
        request.onsuccess();
      });
      return request;
    },
  };
}

function fakeBrowser({ permission = "default", answer = "granted" } = {}) {
  const log = [];
  let subscription = null;
  const pushManager = {
    async getSubscription() {
      return subscription;
    },
    async subscribe(options) {
      log.push(["subscribe", options]);
      subscription = {
        endpoint: "https://push.example.invalid/sub/1",
        toJSON: () => ({ endpoint: "https://push.example.invalid/sub/1", expirationTime: null, keys: { p256dh: KEY, auth: "AAECAwQFBgcICQoLDA0ODw" } }),
        async unsubscribe() {
          log.push(["unsubscribe"]);
          subscription = null;
          return true;
        },
      };
      return subscription;
    },
  };
  const registration = { pushManager };
  let registered = false;
  const Notification = {
    permission,
    async requestPermission() {
      log.push(["prompt"]);
      Notification.permission = answer;
      return answer;
    },
  };
  const env = {
    location: { origin: ORIGIN },
    PushManager: function PushManager() {},
    Notification,
    indexedDB: fakeIndexedDB(),
    atob: (text) => Buffer.from(text, "base64").toString("latin1"),
    navigator: {
      serviceWorker: {
        async register(url, options) {
          log.push(["register", url, options.scope]);
          registered = true;
          return registration;
        },
        get ready() {
          return Promise.resolve(registration);
        },
        async getRegistration() {
          return registered ? registration : undefined;
        },
      },
    },
  };
  const token = () => env.indexedDB.stores.get("sm-push")?.get("session")?.token;
  return { env, log, token };
}

test("without the browser's push APIs nothing is supported and nothing throws", async () => {
  const host = await createHost({}, {});
  assert.deepEqual(await host.call("push.state", { hub: ORIGIN }), { supported: false });
  assert.deepEqual(await host.call("push.enable", { hub: ORIGIN, key: KEY }), { supported: false });
  assert.equal(await host.call("push.session", { hub: ORIGIN, token: "t" }), false);
  assert.deepEqual(await host.call("push.disable", {}), { endpoint: null });
});

test("the service worker is registered at / when the host starts", async () => {
  const { env, log } = fakeBrowser();
  await createHost({}, env);
  await new Promise((resolve) => setTimeout(resolve));
  assert.deepEqual(log[0], ["register", "/sw.js", "/"]);
});

test("a hub on another origin gets no push and no stored token", async () => {
  const { env, token } = fakeBrowser();
  const host = await createHost({}, env);
  assert.deepEqual(await host.call("push.state", { hub: "https://elsewhere.example" }), { supported: false });
  assert.equal(await host.call("push.session", { hub: "https://elsewhere.example", token: "secret" }), false);
  assert.equal(token(), undefined);
});

test("enable asks once, subscribes with the hub's key and keeps the token for the worker", async () => {
  const { env, log, token } = fakeBrowser();
  const host = await createHost({}, env);
  assert.deepEqual(await host.call("push.state", { hub: `${ORIGIN}/` }), { supported: true, permission: "default", subscription: null });
  const state = await host.call("push.enable", { hub: ORIGIN, key: KEY, token: "tok_1" });
  assert.equal(state.permission, "granted");
  assert.deepEqual(state.subscription, { endpoint: "https://push.example.invalid/sub/1", keys: { p256dh: KEY, auth: "AAECAwQFBgcICQoLDA0ODw" } });
  const subscribe = log.find(([kind]) => kind === "subscribe")[1];
  assert.equal(subscribe.userVisibleOnly, true);
  assert.deepEqual([...subscribe.applicationServerKey], [...Buffer.from(KEY, "base64url")]);
  assert.equal(log.filter(([kind]) => kind === "prompt").length, 1);
  assert.equal(token(), "tok_1");
  // The next visit finds the subscription without asking again.
  assert.deepEqual((await host.call("push.state", { hub: ORIGIN })).subscription, state.subscription);
});

test("a refused prompt subscribes nothing", async () => {
  const { env, log } = fakeBrowser({ answer: "denied" });
  const host = await createHost({}, env);
  assert.deepEqual(await host.call("push.enable", { hub: ORIGIN, key: KEY, token: "t" }), { supported: true, permission: "denied", subscription: null });
  assert.equal(log.some(([kind]) => kind === "subscribe"), false);
});

test("session hands over and drops the token; disable unsubscribes and forgets it", async () => {
  const { env, log, token } = fakeBrowser();
  const host = await createHost({}, env);
  assert.equal(await host.call("push.session", { hub: ORIGIN, token: "tok_2" }), true);
  assert.equal(token(), "tok_2");
  await host.call("push.enable", { hub: ORIGIN, key: KEY });
  assert.deepEqual(await host.call("push.disable", {}), { endpoint: "https://push.example.invalid/sub/1" });
  assert.equal(log.some(([kind]) => kind === "unsubscribe"), true);
  assert.equal(token(), undefined);
  assert.deepEqual(await host.call("push.disable", {}), { endpoint: null });
});

test("an unknown name is an error", async () => {
  const host = await createHost({}, {});
  await assert.rejects(host.call("push.nope", {}), /no host function push\.nope/);
});

test("nav.go sends the tab only to this hub's GitHub start or GitHub's authorize page", async () => {
  const went = [];
  const env = { location: { origin: ORIGIN, assign: (url) => went.push(url) } };
  const host = await createHost({}, env);
  const start = `${ORIGIN}/v1/auth/github/authorize?redirect_uri=x&state=s`;
  const github = "https://github.com/login/oauth/authorize?client_id=Iv1.x&state=ost_1";
  assert.equal(await host.call("nav.go", { url: start }), true);
  assert.equal(await host.call("nav.go", { url: github }), true);
  for (const url of [
    `${ORIGIN}/v1/auth/github/token`,
    `${ORIGIN}/elsewhere`,
    "https://evil.example/v1/auth/github/authorize",
    "https://github.com/settings",
    "http://github.com/login/oauth/authorize",
    "https://user:pw@github.com/login/oauth/authorize",
    "javascript:alert(1)",
    "not a url",
  ]) {
    assert.equal(await host.call("nav.go", { url }), false, url);
  }
  assert.equal(await host.call("nav.go", {}), false);
  assert.deepEqual(went, [start, github]);
  // Without a page (headless), nothing goes anywhere.
  assert.equal(await (await createHost({}, {})).call("nav.go", { url: start }), false);
});
