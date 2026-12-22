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
//
// The worker answers Allow / Deny with relative URLs on its own origin, so push is offered only
// when the app talks to the hub that serves this page; elsewhere `supported` is false and no token
// is stored. The app (ui/push.ts) talks to the hub; this module never does. It runs as it is (no
// bundling), in the page and in headless `nsh test` (QuickJS, no `navigator`: unsupported).

const WORKER = "/sw.js";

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
      throw new Error(`no host function ${name}`);
    },
  };
}
