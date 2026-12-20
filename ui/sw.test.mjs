// Unit tests for the service worker (ui/sw.js, M7-009b7), run with `node --test`: the worker runs
// in a vm context with fake browser objects, no browser needed.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import vm from "node:vm";

const SOURCE = readFileSync(new URL("./sw.js", import.meta.url), "utf8");
const ORIGIN = "https://hub.example.com";

function load({ online = true, manifest = { icons: [] } } = {}) {
  const handlers = {};
  const stores = new Map();
  const cacheOf = (name) => {
    if (!stores.has(name)) stores.set(name, new Map());
    const map = stores.get(name);
    return {
      put: async (key, value) => void map.set(typeof key === "string" ? key : new URL(key.url).pathname, value),
      add: async (request) => void map.set(new URL(request.url, ORIGIN).pathname, { cached: true }),
      keys: async () => [...map.keys()],
      delete: async (key) => map.delete(key),
    };
  };
  const shown = [];
  const fetched = [];
  const context = {
    URL,
    Request: class {
      constructor(url, init) {
        this.url = new URL(url, ORIGIN).href;
        Object.assign(this, init);
      }
    },
    Response: { error: () => ({ error: true }) },
    caches: {
      open: async (name) => cacheOf(name),
      keys: async () => [...stores.keys()],
      delete: async (name) => stores.delete(name),
      match: async (key) => [...stores.values()].find((map) => map.has(key))?.get(key),
    },
    fetch: async (request) => {
      const url = typeof request === "string" ? new URL(request, ORIGIN).href : request.url;
      fetched.push(url);
      if (!online) throw new TypeError("offline");
      if (url.endsWith("/manifest.webmanifest")) return { ok: true, json: async () => manifest };
      return { ok: true, type: "basic", clone() { return { copy: url }; } };
    },
    self: {
      location: { origin: ORIGIN },
      addEventListener: (name, fn) => (handlers[name] = fn),
      skipWaiting: async () => {},
      clients: { claim: async () => {} },
      registration: { showNotification: async (title, options) => shown.push({ title, options }) },
    },
    indexedDB: { open: () => { throw new Error("no idb"); } },
  };
  vm.createContext(context);
  vm.runInContext(SOURCE, context);
  return { handlers, stores, shown, fetched };
}

/** Runs the fetch handler; returns what it answered with (undefined: it let the browser fetch). */
async function get(sw, path, mode = "no-cors") {
  let answer;
  const waits = [];
  sw.handlers.fetch({
    request: { method: "GET", url: `${ORIGIN}${path}`, mode },
    respondWith: (promise) => (answer = promise),
    waitUntil: (promise) => waits.push(promise),
  });
  const reply = answer === undefined ? undefined : await answer;
  await Promise.all(waits);
  return reply;
}

test("the API and the worker itself are never kept", async () => {
  const sw = load();
  for (const path of ["/v1/threads", "/v1/push/vapid-public-key", "/healthz", "/sw.js", "/t/thr_1", "/v1/x/app.js"]) {
    assert.equal(await get(sw, path), undefined, path);
  }
});

test("the app's files are fetched first and kept, then answer offline", async () => {
  const sw = load();
  for (const path of ["/app.1a2b.js", "/nsh.1a2b.wasm", "/index.1a2b.css", "/icons/192.1a2b.png", "/snippets.1a2b/x.js", "/assets/font.woff2"]) {
    assert.ok(await get(sw, path), path);
    assert.ok(sw.stores.get("sm-app-v1").has(path), `${path} kept`);
  }
});

test("a navigation offline gets the kept page", async () => {
  const sw = load();
  await get(sw, "/", "navigate");
  assert.deepEqual(sw.stores.get("sm-app-v1").get("/"), { copy: `${ORIGIN}/` });
  const offline = load({ online: false });
  offline.stores.set("sm-app-v1", new Map([["/", { page: true }]]));
  assert.deepEqual(await get(offline, "/pair?code=abcdefgh", "navigate"), { page: true });
  assert.deepEqual(await get(offline, "/app.9.js"), { error: true });
});

test("other deploys' files are dropped past the limit", async () => {
  const sw = load();
  for (let i = 0; i < 90; i += 1) await get(sw, `/app.${i}.js`);
  const kept = [...sw.stores.get("sm-app-v1").keys()];
  assert.equal(kept.length, 80);
  assert.ok(!kept.includes("/app.0.js") && kept.includes("/app.89.js"));
});

test("a notification uses the manifest's 192 icon", async () => {
  const sw = load({ manifest: { icons: [{ src: "icons/512.ab.png", sizes: "512x512" }, { src: "icons/192.cd.png", sizes: "192x192" }] } });
  await sw.handlers.push({ data: { json: () => ({ title: "Approval needed" }) }, waitUntil: (p) => p });
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(sw.shown[0].title, "Approval needed");
  assert.equal(sw.shown[0].options.icon, "/icons/192.cd.png");
});

test("a notification skips the maskable icons (art shrunk for launchers to crop)", async () => {
  const icons = [
    { src: "/icons/maskable-192.ef.png", sizes: "192x192", purpose: "maskable" },
    { src: "/icons/192.cd.png", sizes: "192x192", purpose: "any" },
  ];
  const sw = load({ manifest: { icons } });
  await sw.handlers.push({ data: { json: () => ({ title: "Approval needed" }) }, waitUntil: (p) => p });
  await new Promise((resolve) => setTimeout(resolve, 10));
  assert.equal(sw.shown[0].options.icon, "/icons/192.cd.png");
});
