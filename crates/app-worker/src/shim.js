// Runs before a previewed app's own code. The app has no origin here (lib.rs), so asking for storage
// would throw; it gets one that lasts as long as the page. This is a kindness, not the fence: the fence
// is the frame's sandbox and the policy in lib.rs.
(() => {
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
