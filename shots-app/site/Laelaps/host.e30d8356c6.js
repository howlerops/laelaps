// The app's web page host (nsh.json `web.host`, M7-009b6): what only the browser page can do for
// the app, reached with `host.call(name, args)`. It registers the service worker /sw.js at scope /
// (the shell cache and Web Push, client-api.md §5.8) and answers:
//
//   push.state   { hub }               -> { supported, permission?, subscription? }
//   push.enable  { hub, key, token }   -> the permission prompt, then the browser's subscription
//   push.session { hub, token|null }   -> hands the session to the worker (IndexedDB `sm-push`)
//   push.disable {}                    -> { endpoint }: unsubscribes and forgets the token
//   nav.go       { url }               -> true: this tab goes to `url` (GitHub sign-in, M2-003i);
//                                         only this page's /v1/auth/github/authorize or GitHub's
//                                         https://github.com/login/oauth/authorize, else false
//   files.pick   {}                    -> [{ id, name, type, size, changed }], or null without a page:
//                                         the browser's own files, not read into memory as nsh's
//                                         Picker does, so a phone can add a long film (IDEA-017)
//   files.part   { id, from, to }      -> a blob: URL of those bytes, for one fetch
//   files.close  { id }                -> true: the file is not needed any more
//   record.state {}                    -> { supported }: whether this browser records sound (IDEA-018)
//   record.start {}                    -> asks for the microphone: { id, type }, or { error }: "denied",
//                                         "none", "busy" or "failed"
//   record.keep  { id, name }          -> true: an ended one goes to the device's downloads
//   record.look  { id, from, to }      -> { size, seconds, level, quiet, ended, why, url, head }: how far it is,
//                                         and a blob: URL of the bytes `from` to `to`, if any are there
//   record.stop  { id }                -> true, once its last bytes are there
//   record.close { id }                -> true: the recording is not needed any more
//
// The worker answers Allow / Deny with relative URLs on its own origin, so push is offered only
// when the app talks to the hub that serves this page; elsewhere `supported` is false and no token
// is stored. The app (ui/push.ts) talks to the hub; this module never does. It runs as it is (no
// bundling), in the page and in headless `nsh test` (QuickJS, no `navigator`: unsupported).

const WORKER = "/sw.js";

/**
 * A browser writes a WebM recording as it comes: it does not say how long it is, nor where in it a moment
 * is, so a player has to load all of it up to there. This keeps room for both at its front while the
 * bytes go by, and `end` gives what belongs there (`head`, as long as the front that was sent) and the
 * list of places that goes at its end (`tail`). A recording it cannot follow stays as it is.
 */
export function webmIndex() {
  const [SEGMENT, INFO, CLUSTER, TIME, BLOCK, GROUP, IN_GROUP] = [0x18538067, 0x1549a966, 0x1f43b675, 0xe7, 0xa3, 0xa0, 0xa1];
  const ROOM = 26; // for the pointer to the list
  const LENGTH = 11; // for how long it is
  const number = (n, bytes) => Array.from({ length: bytes }, (_, i) => Math.floor(n / 2 ** (8 * (bytes - 1 - i))) % 256);
  const long = (n) => [1, ...number(n, 7)];
  const empty = (bytes) => [0xec, 0x80 | (bytes - 2), ...new Array(bytes - 2).fill(0)];
  /** The element at `at`: its id, where its content starts, and its size (null: until the next one). */
  const element = (b, at) => {
    const wide = (n) => Math.clz32(b[n]) - 23;
    const ids = wide(at);
    if (!(ids <= 4) || at + ids >= b.length) return null;
    const sizes = wide(at + ids);
    const from = at + ids + sizes;
    if (from > b.length) return null;
    const read = (n, count, first) => b.subarray(n + 1, n + count).reduce((sum, byte) => sum * 256 + byte, first);
    const size = read(at + ids, sizes, b[at + ids] & (0xff >> sizes));
    return { id: read(at, ids, b[at]), from, size: size === 2 ** (7 * sizes) - 1 ? null : size };
  };
  let head = null; // the front as it was sent, and where its two rooms are
  let lost = false;
  let rest = new Uint8Array(0);
  let gone = 0; // bytes before `rest`
  let [cluster, last, step, track] = [0, 0, 0, 1];
  const places = [];
  const front = (b) => {
    for (let at = 0; ; ) {
      const e = element(b, at);
      if (!e) return null;
      if (e.id !== SEGMENT) {
        at = e.from + e.size;
        continue;
      }
      let info = element(b, e.from);
      // Some leave room for a list of their own, which would point at the wrong places now.
      while (info && (info.id === 0xec || info.id === 0x114d9b74) && info.size !== null) info = element(b, info.from + info.size);
      if (info?.id !== INFO || info.size === null || info.from + info.size > b.length) return null;
      const open = [...b.subarray(0, e.from), ...empty(ROOM), 0x15, 0x49, 0xa9, 0x66, ...long(info.size + LENGTH)];
      head = { bytes: new Uint8Array([...open, ...empty(LENGTH)]), start: e.from, room: e.from, length: open.length };
      const out = new Uint8Array(head.bytes.length + b.length - info.from);
      out.set(head.bytes);
      out.set(b.subarray(info.from), head.bytes.length);
      return out;
    }
  };
  const follow = (b) => {
    const all = new Uint8Array(rest.length + b.length);
    all.set(rest);
    all.set(b, rest.length);
    let at = 0;
    for (let e = element(all, at); e; e = element(all, at)) {
      const into = e.id === SEGMENT || e.id === CLUSTER || e.id === GROUP;
      if (!into && (e.size === null || e.from + e.size > all.length)) break;
      if (e.id === CLUSTER) places.push({ at: gone + at - head.start, time: null });
      if (e.id === TIME) {
        cluster = all.subarray(e.from, e.from + e.size).reduce((sum, byte) => sum * 256 + byte, 0);
        if (places.length) places[places.length - 1].time = cluster;
      }
      if (e.id === BLOCK || e.id === IN_GROUP) {
        const time = cluster + (((all[e.from + 1] << 8) | all[e.from + 2]) << 16 >> 16);
        track = all[e.from] & 0x7f;
        if (time > last) [step, last] = [time - last, time];
      }
      at = into ? e.from : e.from + e.size;
    }
    gone += at;
    rest = all.slice(at);
  };
  return {
    add(b) {
      if (lost) return b;
      const out = head ? b : front(b);
      if (!out) {
        lost = true;
        return b;
      }
      follow(out);
      return out;
    },
    end() {
      const known = places.filter((p) => p.time !== null);
      if (lost || !head || rest.length || !known.length) return null;
      const points = known.flatMap((p) => [0xbb, 0x95, 0xb3, 0x84, ...number(p.time, 4), 0xb7, 0x8d, 0xf7, 0x81, track, 0xf1, 0x88, ...number(p.at, 8)]);
      const pointer = [0x11, 0x4d, 0x9b, 0x74, 0x95, 0x4d, 0xbb, 0x92, 0x53, 0xab, 0x84, 0x1c, 0x53, 0xbb, 0x6b, 0x53, 0xac, 0x88, ...number(gone - head.start, 8)];
      const front = head.bytes.slice();
      front.set(pointer, head.room);
      front.set([0x44, 0x89, 0x88], head.length);
      new DataView(front.buffer).setFloat64(head.length + 3, last + step);
      return { head: front, tail: new Uint8Array([0x1c, 0x53, 0xbb, 0x6b, ...long(points.length), ...points]) };
    },
  };
}

export async function createHost(player, env = globalThis) {
  const nav = env.navigator;
  const supported = () =>
    Boolean(nav && nav.serviceWorker && env.PushManager && env.Notification && env.indexedDB && env.location);
  const sameOrigin = (hub) => typeof hub === "string" && hub.replace(/\/+$/, "") === env.location.origin;
  const offered = (args) => supported() && sameOrigin(args.hub);

  const registerWorker = () => nav.serviceWorker.register(WORKER, { scope: "/" });
  if (supported()) registerWorker().catch(() => {});

  // ---- the session token the worker reads (store `kv`, key `session`, as sw.js expects) ------
  function withStore(mode, work) {
    return new Promise((resolve) => {
      let open;
      try {
        open = env.indexedDB.open("sm-push", 1);
      } catch {
        resolve(false);
        return;
      }
      open.onupgradeneeded = () => open.result.createObjectStore("kv");
      open.onerror = () => resolve(false);
      open.onsuccess = () => {
        const db = open.result;
        const tx = db.transaction("kv", mode);
        work(tx.objectStore("kv"));
        tx.oncomplete = () => {
          db.close();
          resolve(true);
        };
        tx.onerror = tx.onabort = () => {
          db.close();
          resolve(false);
        };
      };
    });
  }
  const remember = (token) => withStore("readwrite", (store) => store.put({ token }, "session"));
  const forget = () => withStore("readwrite", (store) => store.delete("session"));

  const keyBytes = (text) => {
    const raw = env.atob(String(text).replace(/-/g, "+").replace(/_/g, "/"));
    return Uint8Array.from(raw, (c) => c.charCodeAt(0));
  };
  const current = async () => {
    const registration = await nav.serviceWorker.getRegistration("/");
    return registration ? registration.pushManager.getSubscription() : null;
  };
  const plain = (subscription) => {
    if (!subscription) return null;
    const { endpoint, keys } = subscription.toJSON();
    return { endpoint, keys: { p256dh: keys.p256dh, auth: keys.auth } };
  };

  // The only places `nav.go` sends this tab: the start of the GitHub sign-in on this page's own
  // hub, and GitHub's authorize page (a link from Settings starts there).
  const navAllowed = (url) => {
    let target;
    try {
      target = new URL(url);
    } catch {
      return false;
    }
    if (target.username || target.password) return false;
    if (target.origin === env.location.origin) return target.pathname === "/v1/auth/github/authorize";
    return target.origin === "https://github.com" && target.pathname === "/login/oauth/authorize";
  };

  // ---- files a person picked, kept as the browser's handles until the app is done with them -------
  const picked = new Map();
  let files = 0;
  const pick = (root) =>
    new Promise((resolve) => {
      const input = root.createElement("input");
      input.type = "file";
      input.multiple = true;
      input.style.display = "none";
      const answer = (list) => {
        input.remove();
        resolve(
          list.map((file) => {
            const id = `f${++files}`;
            picked.set(id, file);
            return { id, name: file.name, type: file.type, size: file.size, changed: file.lastModified };
          }),
        );
      };
      input.addEventListener("change", () => answer([...(input.files ?? [])]));
      input.addEventListener("cancel", () => answer([]));
      root.body.append(input);
      input.click();
    });

  // ---- the microphone: one recording at a time, its bytes kept until the app has saved them ---------
  const SOUND = ["audio/webm;codecs=opus", "audio/mp4;codecs=mp4a.40.2", "audio/mp4"];
  // Safari plays its own kind best.
  if (/Apple/.test(nav?.vendor ?? "")) SOUND.push(SOUND.shift());
  /** Bytes come this often, so a page that closes loses no more. */
  const SLICE_MS = 3000;
  let mic = null;
  let mics = 0;
  const leaving = (event) => event.preventDefault();
  let asking = false;
  const listen = async () => {
    // One whose sound is not all saved is still here, also after it ended.
    if (mic || asking) return { error: "busy" };
    asking = true;
    try {
      return await begin();
    } finally {
      asking = false;
    }
  };
  const begin = async () => {
    let stream;
    try {
      stream = await nav.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
    } catch (error) {
      return { error: { NotAllowedError: "denied", SecurityError: "denied", NotFoundError: "none", NotReadableError: "busy" }[error?.name] ?? "failed" };
    }
    const type = SOUND.find((t) => env.MediaRecorder.isTypeSupported?.(t));
    let recorder;
    try {
      recorder = new env.MediaRecorder(stream, { ...(type && { mimeType: type }), audioBitsPerSecond: 48_000 });
      recorder.start(SLICE_MS);
    } catch {
      for (const t of stream.getTracks()) t.stop();
      return { error: "failed" };
    }
    const [track] = stream.getAudioTracks();
    const now = { id: `r${++mics}`, chunks: [], size: 0, head: null, level: 0, quiet: track.muted, ended: false, why: null, began: env.performance.now(), seconds: 0 };
    const passed = () => (env.performance.now() - now.began) / 1000;
    // How loud it is, so that a person sees that they are heard.
    let context = null;
    let meter = null;
    try {
      context = new env.AudioContext();
      const ear = context.createAnalyser();
      context.createMediaStreamSource(stream).connect(ear);
      const wave = new Float32Array(ear.fftSize);
      meter = env.setInterval(() => {
        ear.getFloatTimeDomainData(wave);
        now.level = Math.min(1, Math.max(now.level, ...wave.map(Math.abs)));
      }, 80);
    } catch {
      now.level = null;
    }
    // A phone that locks its screen stops the page, and the recording with it.
    let lock = null;
    const awake = async () => {
      if (now.closed || env.document.visibilityState !== "visible") return;
      lock = await nav.wakeLock?.request("screen").catch(() => null);
    };
    const turned = () => {
      if (env.document.visibilityState === "visible") void awake();
      else if (recorder.state === "recording") recorder.requestData();
    };
    const index = /webm/.test(recorder.mimeType || type || "") ? webmIndex() : null;
    // One slice after the other, and the end after all of them.
    let work = Promise.resolve();
    const add = (blob) => {
      now.chunks.push(blob);
      now.size += blob.size;
    };
    let left = false;
    const over = async () => {
      if (left) return;
      left = true;
      now.seconds = passed();
      await work;
      const found = index?.end();
      if (found) {
        add(new Blob([found.tail]));
        now.head = btoa(String.fromCharCode(...found.head));
      }
      now.ended = true;
      env.clearInterval(meter);
      context?.close().catch(() => {});
      for (const t of stream.getTracks()) t.stop();
      now.done();
    };
    // Until its last sound is saved, the page is held and the screen stays on.
    now.close = () => {
      now.closed = true;
      void lock?.release().catch(() => {});
      env.document.removeEventListener("visibilitychange", turned);
      env.removeEventListener("beforeunload", leaving);
    };
    now.over = new Promise((resolve) => (now.done = resolve));
    // One that stopped by itself still brings its last sound, and says when that was all.
    now.stop = () => (recorder.state === "inactive" ? void env.setTimeout(over, 1000) : recorder.stop());
    now.passed = passed;
    // What came in is there, and once it stopped, all of it.
    now.settled = () => (left ? now.over : work);
    recorder.addEventListener("dataavailable", ({ data }) => {
      if (!data.size) return;
      work = work.then(async () => add(index ? new Blob([index.add(new Uint8Array(await data.arrayBuffer()))]) : data)).catch(() => add(data));
    });
    recorder.addEventListener("stop", over);
    recorder.addEventListener("error", () => {
      now.why ??= "failed";
      now.stop();
    });
    // Another app took the microphone, or it was unplugged.
    track.addEventListener("ended", () => {
      now.why ??= "interrupted";
      now.stop();
    });
    track.addEventListener("mute", () => (now.quiet = true));
    track.addEventListener("unmute", () => (now.quiet = false));
    mic = now;
    env.document.addEventListener("visibilitychange", turned);
    env.addEventListener("beforeunload", leaving);
    void awake();
    return { id: now.id, type: recorder.mimeType || type || "audio/mp4" };
  };
  const look = async ({ from, to }) => {
    await mic.settled();
    const { size, level, quiet, ended, why, head } = mic;
    mic.level = level === null ? null : 0;
    const url = size > from ? env.URL.createObjectURL(new Blob(mic.chunks).slice(from, Math.min(to, size))) : null;
    if (url) env.setTimeout(() => env.URL.revokeObjectURL(url), 60_000);
    return { size, seconds: ended ? mic.seconds : mic.passed(), level, quiet, ended, why, url, head };
  };

  return {
    async call(name, args) {
      const a = args && typeof args === "object" ? args : {};
      if (name === "push.state") {
        if (!offered(a)) return { supported: false };
        const permission = env.Notification.permission;
        return { supported: true, permission, subscription: permission === "granted" ? plain(await current()) : null };
      }
      if (name === "push.enable") {
        if (!offered(a)) return { supported: false };
        const permission = await env.Notification.requestPermission();
        if (permission !== "granted") return { supported: true, permission, subscription: null };
        await registerWorker();
        const registration = await nav.serviceWorker.ready;
        let subscription = await registration.pushManager.getSubscription();
        if (!subscription) {
          subscription = await registration.pushManager.subscribe({
            userVisibleOnly: true,
            applicationServerKey: keyBytes(a.key),
          });
        }
        if (typeof a.token === "string" && a.token) await remember(a.token);
        return { supported: true, permission, subscription: plain(subscription) };
      }
      if (name === "push.session") {
        if (!offered(a)) return false;
        return typeof a.token === "string" && a.token ? remember(a.token) : forget();
      }
      if (name === "push.disable") {
        if (!supported()) return { endpoint: null };
        let endpoint = null;
        try {
          const subscription = await current();
          if (subscription) {
            endpoint = subscription.endpoint;
            await subscription.unsubscribe();
          }
        } catch {
          // Nothing subscribed.
        }
        await forget();
        return { endpoint };
      }
      if (name === "nav.go") {
        if (!env.location || typeof a.url !== "string" || !navAllowed(a.url)) return false;
        env.location.assign(a.url);
        return true;
      }
      if (name === "files.pick") return env.document?.body ? pick(env.document) : null;
      if (name === "files.part") {
        const file = picked.get(a.id);
        if (!file) throw new Error("this file is not open any more");
        const url = env.URL.createObjectURL(file.slice(a.from, a.to));
        // The app fetches it at once; the bytes it got do not need the URL.
        env.setTimeout(() => env.URL.revokeObjectURL(url), 60_000);
        return url;
      }
      if (name === "files.close") return picked.delete(a.id);
      if (name === "record.state") return { supported: Boolean(nav?.mediaDevices?.getUserMedia && env.MediaRecorder && env.document) };
      if (name === "record.start") return listen();
      if (name.startsWith("record.")) {
        if (!mic || mic.id !== a.id) throw new Error("this recording is not here any more");
        if (name === "record.look") return look(a);
        if (name === "record.stop" || name === "record.close") {
          mic.stop();
          await mic.over;
          if (name === "record.close") {
            mic?.close();
            mic = null;
          }
          return true;
        }
        if (name === "record.keep") {
          await mic.over;
          const all = new Blob(mic.chunks);
          const front = mic.head ? Uint8Array.from(atob(mic.head), (c) => c.charCodeAt(0)) : new Uint8Array(0);
          const link = env.document.createElement("a");
          link.href = env.URL.createObjectURL(new Blob([front, all.slice(front.length)], { type: "application/octet-stream" }));
          link.download = a.name;
          link.click();
          env.setTimeout(() => env.URL.revokeObjectURL(link.href), 60_000);
          return true;
        }
      }
      throw new Error(`no host function ${name}`);
    },
  };
}
