// Unit tests of ui/web-host.js (the page's host module, M7-009b6) on fake browser objects:
// `node --test ui/web-host.test.mjs`. The real browser APIs (a push service, a permission prompt)
// cannot run headless; the app's half is tested against a live hub in ui/e2e/push.test.tsx.
import assert from "node:assert/strict";
import { test } from "node:test";
import { createHost, webmIndex } from "./web-host.js";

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

test("a picked file stays the browser's, and is read a part at a time", async () => {
  const inputs = [];
  const document = {
    body: { append: () => {} },
    createElement: () => {
      const on = {};
      const input = { style: {}, files: [], addEventListener: (name, run) => (on[name] = run), remove: () => (input.gone = true), click: () => inputs.push({ input, on }) };
      return input;
    },
  };
  const urls = new Map();
  const URL = {
    createObjectURL: (blob) => (urls.set(`blob:${urls.size}`, blob), `blob:${urls.size - 1}`),
    revokeObjectURL: (url) => urls.delete(url),
  };
  const later = [];
  const host = await createHost({}, { document, URL, setTimeout: (run) => later.push(run) });
  const asked = host.call("files.pick", {});
  const { input, on } = inputs[0];
  assert.deepEqual([input.type, input.multiple], ["file", true]);
  input.files = [new File(["what was said"], "Walk.m4a", { type: "audio/mp4", lastModified: 5 })];
  on.change();
  const [{ id, ...about }] = await asked;
  assert.deepEqual(about, { name: "Walk.m4a", type: "audio/mp4", size: 13, changed: 5 });
  assert.equal(input.gone, true);
  const url = await host.call("files.part", { id, from: 5, to: 8 });
  assert.equal(await urls.get(url).text(), "was");
  later[0]();
  assert.equal(urls.size, 0);
  assert.equal(await host.call("files.close", { id }), true);
  await assert.rejects(host.call("files.part", { id, from: 0, to: 1 }), /not open any more/);
  // Nothing picked, and no page at all.
  const none = host.call("files.pick", {});
  inputs[1].on.cancel();
  assert.deepEqual(await none, []);
  assert.equal(await (await createHost({}, {})).call("files.pick", {}), null);
});

/** A browser with a microphone the test speaks into. */
function fakeMicrophone({ refuse = null, broken = false } = {}) {
  const events = (target) => {
    const on = {};
    target.addEventListener = (name, run) => (on[name] ??= new Set()).add(run);
    target.removeEventListener = (name, run) => on[name]?.delete(run);
    target.fire = (name, event = {}) => [...(on[name] ?? [])].forEach((run) => run(event));
    return target;
  };
  const track = events({ muted: false, stopped: false, stop: () => (track.stopped = true) });
  const seen = { locks: 0, asked: null, recorders: [] };
  const urls = [];
  const env = events({
    document: events({ visibilityState: "visible", body: {}, createElement: () => (seen.link = { click: () => (seen.link.clicked = true) }) }),
    navigator: {
      mediaDevices: {
        async getUserMedia(what) {
          seen.asked = what;
          if (refuse) throw Object.assign(new Error("no"), { name: refuse });
          return { getAudioTracks: () => [track], getTracks: () => [track] };
        },
      },
      wakeLock: { request: async () => (seen.locks++, { release: async () => {} }) },
    },
    MediaRecorder: class {
      static isTypeSupported = (type) => type.startsWith("audio/webm");
      constructor(stream, options) {
        events(this);
        this.state = "inactive";
        this.mimeType = options.mimeType;
        seen.recorders.push(this);
      }
      start() {
        if (broken) throw new Error("NotSupportedError");
        this.state = "recording";
      }
      say(words) {
        this.fire("dataavailable", { data: new Blob([words]) });
      }
      requestData() {
        this.say("flushed.");
      }
      stop() {
        if (this.state === "inactive") throw new Error("stopped twice");
        this.state = "inactive";
        queueMicrotask(() => {
          this.say("end");
          this.fire("stop");
        });
      }
    },
    performance: { now: () => seen.now ?? 0 },
    URL: { createObjectURL: (blob) => (urls.push(blob), `blob:${urls.length - 1}`), revokeObjectURL: () => {} },
    setTimeout: (run, ms) => (ms < 5000 ? setTimeout(run, ms / 100) : 0),
    setInterval: () => 0,
    clearInterval: () => {},
  });
  return { env, track, seen, heard: (url) => urls[Number(url.slice(5))].text() };
}

test("a talk is recorded a piece at a time, and its last bytes come before stop answers", async () => {
  const { env, track, seen, heard } = fakeMicrophone();
  const host = await createHost({}, env);
  assert.deepEqual(await host.call("record.state", {}), { supported: true });
  const { id, type } = await host.call("record.start", {});
  assert.equal(type, "audio/webm;codecs=opus");
  assert.equal(seen.asked.audio.channelCount, 1);
  assert.deepEqual(await host.call("record.start", {}), { error: "busy" }, "one at a time");
  const [recorder] = seen.recorders;
  recorder.say("one.");
  recorder.say("two.");
  seen.now = 5000;
  const some = await host.call("record.look", { id, from: 2, to: 6 });
  assert.deepEqual([some.size, some.seconds, some.ended, some.level], [8, 5, false, null]);
  assert.equal(await heard(some.url), "e.tw");
  assert.equal((await host.call("record.look", { id, from: 8, to: 99 })).url, null);
  // The page is left for another one: what the browser holds back comes out, and a lock is asked for again.
  env.document.visibilityState = "hidden";
  env.document.fire("visibilitychange");
  env.document.visibilityState = "visible";
  env.document.fire("visibilitychange");
  assert.equal(seen.locks, 2);
  let warned = 0;
  env.fire("beforeunload", { preventDefault: () => warned++ });
  assert.equal(await host.call("record.stop", { id }), true);
  const all = await host.call("record.look", { id, from: 0, to: 99 });
  assert.equal(await heard(all.url), "one.two.flushed.end");
  assert.deepEqual([all.ended, all.why, track.stopped], [true, null, true]);
  env.fire("beforeunload", { preventDefault: () => warned++ });
  assert.equal(warned, 2, "its end may not be saved yet");
  assert.equal(await host.call("record.stop", { id }), true, "again changes nothing");
  assert.deepEqual(await host.call("record.start", {}), { error: "busy" }, "no other one takes its place");
  assert.equal(await host.call("record.keep", { id, name: "Talk.webm" }), true);
  assert.deepEqual([seen.link.download, seen.link.clicked, await heard(seen.link.href)], ["Talk.webm", true, "one.two.flushed.end"]);
  assert.equal(await host.call("record.close", { id }), true);
  env.fire("beforeunload", { preventDefault: () => warned++ });
  assert.equal(warned, 2, "nothing holds the page after it");
  await assert.rejects(host.call("record.look", { id, from: 0, to: 1 }), /not here any more/);
  assert.ok((await host.call("record.start", {})).id, "and another one can begin");
});

test("a microphone that is refused or taken away says so", async () => {
  for (const [name, error] of [["NotAllowedError", "denied"], ["NotFoundError", "none"], ["NotReadableError", "busy"], ["AbortError", "failed"]]) {
    const host = await createHost({}, fakeMicrophone({ refuse: name }).env);
    assert.deepEqual(await host.call("record.start", {}), { error });
  }
  const { env, track, seen, heard } = fakeMicrophone();
  const host = await createHost({}, env);
  const { id } = await host.call("record.start", {});
  seen.recorders[0].say("one.");
  track.fire("mute");
  assert.equal((await host.call("record.look", { id, from: 0, to: 0 })).quiet, true);
  track.fire("ended");
  await host.call("record.stop", { id });
  const all = await host.call("record.look", { id, from: 0, to: 99 });
  assert.deepEqual([all.ended, all.why, await heard(all.url)], [true, "interrupted", "one.end"]);
  assert.deepEqual(await (await createHost({}, {})).call("record.state", {}), { supported: false });
});

test("two presses at once are one recording, and what cannot start leaves no microphone on", async () => {
  const { env, seen } = fakeMicrophone();
  const host = await createHost({}, env);
  const [one, two] = await Promise.all([host.call("record.start", {}), host.call("record.start", {})]);
  assert.ok(one.id);
  assert.deepEqual([two, seen.recorders.length], [{ error: "busy" }, 1]);

  const broken = fakeMicrophone({ broken: true });
  const other = await createHost({}, broken.env);
  assert.deepEqual(await other.call("record.start", {}), { error: "failed" });
  assert.equal(broken.track.stopped, true);
});

test("a microphone that goes away brings its last sound", async () => {
  const { env, track, seen, heard } = fakeMicrophone();
  const host = await createHost({}, env);
  const { id } = await host.call("record.start", {});
  const [recorder] = seen.recorders;
  recorder.say("one.");
  // The browser ended the recorder with the track, and its last bytes are still on their way.
  recorder.state = "inactive";
  track.fire("ended");
  recorder.say("end");
  recorder.fire("stop");
  await host.call("record.stop", { id });
  const all = await host.call("record.look", { id, from: 0, to: 99 });
  assert.deepEqual([all.ended, all.why, await heard(all.url)], [true, "interrupted", "one.end"]);
});

test("a WebM recording gets its length and its places at the end, and one that was cut off still plays", () => {
  const el = (id, ...body) => [...id, 0x80 | body.flat().length, ...body.flat()];
  const block = (ms) => el([0xa3], 0x81, ms >> 8, ms & 255, 0x80, 1, 2, 3);
  // A cluster has no size while it is written.
  const cluster = (time, ...at) => [0x1f, 0x43, 0xb6, 0x75, 0xff, ...el([0xe7], time >> 8, time & 255), ...at.flatMap(block)];
  const front = [...el([0x1a, 0x45, 0xdf, 0xa3], 0x42, 0x86, 0x81, 1), 0x18, 0x53, 0x80, 0x67, 1, ...new Array(7).fill(255)];
  const info = el([0x15, 0x49, 0xa9, 0x66], 0x2a, 0xd7, 0xb1, 0x83, 15, 66, 64);
  const tracks = el([0x16, 0x54, 0xae, 0x6b], ...el([0xae], 0xd7, 0x81, 1));
  const bytes = new Uint8Array([...front, ...info, ...tracks, ...cluster(0, 0, 60, 120), ...cluster(1000, 0, 60)]);
  for (const first of [80, bytes.length]) {
    const index = webmIndex();
    const sent = [];
    for (let at = 0; at < bytes.length; at = at ? at + 7 : first) sent.push(...index.add(bytes.subarray(at, at ? at + 7 : first)));
    const { head, tail } = index.end();
    const view = (list, at) => new DataView(new Uint8Array(list).buffer).getFloat64(at);
    const [whole, before] = [[...head, ...sent.slice(head.length), ...tail], front.length];
    assert.equal(whole.length, sent.length + tail.length, "the front has the room it needs");
    const find = (id, from = 0) => whole.findIndex((_, i) => i >= from && id.every((byte, n) => whole[i + n] === byte));
    assert.equal(view(whole, find([0x44, 0x89, 0x88]) + 3), 1120);
    const pointer = find([0x53, 0xac, 0x88]) + 3;
    const place = (at) => whole.slice(at, at + 8).reduce((sum, byte) => sum * 256 + byte, 0) + before;
    assert.deepEqual(whole.slice(place(pointer), place(pointer) + 4), [0x1c, 0x53, 0xbb, 0x6b], "it says where the list is");
    const second = find([0xf1, 0x88], find([0xb3, 0x84, 0, 0, 3, 232]));
    assert.deepEqual(whole.slice(place(second + 2), place(second + 2) + 9), cluster(1000).slice(0, 9), "and the list, where a second in is");
    assert.deepEqual(sent.slice(-(bytes.length - front.length - info.length)), [...bytes].slice(front.length + info.length), "no sound is touched");
  }
  // Something else comes through as it is.
  const other = webmIndex();
  assert.deepEqual([...other.add(new Uint8Array([1, 2, 3, 4, 5, 6, 7, 8, 9]))], [1, 2, 3, 4, 5, 6, 7, 8, 9]);
  assert.equal(other.end(), null);
});
