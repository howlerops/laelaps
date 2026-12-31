// Runs before a previewed app's own code. The app has no origin here (lib.rs), so asking for storage
// would throw; it gets one that lasts as long as the page. This is a kindness, not the fence: the fence
// is the frame's sandbox and the policy in lib.rs.
(() => {
  // Once live, an app is at the root of its address and its server is at /api/ there. Here the root is the
  // frame, so what the app asks at /api/ goes to its own server.
  const root = location.pathname.match(/^\/f\/[0-9a-f]{32}(?=\/)/)?.[0] ?? "";
  const own = (url) => {
    try {
      const at = new URL(url, document.baseURI);
      if (!root || at.origin !== location.origin || !/^\/api(\/|$)/.test(at.pathname)) return url;
      at.pathname = root + at.pathname;
      return at.href;
    } catch {
      return url;
    }
  };
  const { fetch, XMLHttpRequest, EventSource } = window;
  window.fetch = (what, init) => fetch(what instanceof Request ? new Request(own(what.url), what) : own(what), init);
  const { open } = XMLHttpRequest.prototype;
  XMLHttpRequest.prototype.open = function (method, url, ...rest) {
    return open.call(this, method, own(url), ...rest);
  };
  window.EventSource = class extends EventSource {
    constructor(url, init) {
      super(own(url), init);
    }
  };
  for (const name of ["localStorage", "sessionStorage"]) {
    const kept = new Map();
    const store = {
      getItem: (key) => kept.get(String(key)) ?? null,
      setItem: (key, value) => void kept.set(String(key), String(value)),
      removeItem: (key) => void kept.delete(String(key)),
      clear: () => kept.clear(),
      key: (n) => [...kept.keys()][n] ?? null,
      get length() {
        return kept.size;
      },
    };
    try {
      Object.defineProperty(window, name, { value: store, configurable: true, writable: true });
    } catch {}
  }
  for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "RTCDataChannel"]) {
    try {
      Object.defineProperty(window, name, { value: undefined, configurable: true, writable: true });
    } catch {}
  }
})();
