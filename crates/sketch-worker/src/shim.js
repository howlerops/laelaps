// Runs before a sketch's own code. Pages are often written for an address of their own; here they have
// none (no storage, no dialogs, nowhere to go), so what would throw or do nothing works a little.
// This is a kindness, not the fence: the fence is the frame's sandbox and the policy in lib.rs.
(() => {
  const say = (text) => {
    const note = document.createElement("div");
    note.textContent = String(text ?? "");
    note.setAttribute("role", "status");
    note.style.cssText =
      "position:fixed;left:50%;bottom:24px;transform:translateX(-50%);max-width:min(90vw,420px);padding:12px 16px;border-radius:8px;background:#24262b;color:#fbfaf7;font:16px/1.4 system-ui,sans-serif;z-index:2147483647";
    (document.body ?? document.documentElement).append(note);
    setTimeout(() => note.remove(), 3500);
  };
  const put = (name, value) => {
    try {
      Object.defineProperty(window, name, { value, configurable: true, writable: true });
    } catch {}
  };
  for (const name of ["localStorage", "sessionStorage"]) {
    const kept = new Map();
    put(name, {
      getItem: (key) => kept.get(String(key)) ?? null,
      setItem: (key, value) => void kept.set(String(key), String(value)),
      removeItem: (key) => void kept.delete(String(key)),
      clear: () => kept.clear(),
      key: (n) => [...kept.keys()][n] ?? null,
      get length() {
        return kept.size;
      },
    });
  }
  put("alert", say);
  put("confirm", () => true);
  put("prompt", (_text, value) => value ?? "");
  for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection", "RTCDataChannel"]) put(name, undefined);

  addEventListener("click", (event) => {
    const link = event.target instanceof Element ? event.target.closest("a[href], area[href]") : null;
    const href = link?.getAttribute("href") ?? "";
    if (!link || event.defaultPrevented || /^\s*javascript:/i.test(href)) return;
    event.preventDefault();
    if (!href.startsWith("#")) return say("In a sketch, links to other pages go nowhere.");
    if (href.length > 1) location.hash = href;
    const there = document.getElementById(decodeURIComponent(href.slice(1)));
    if (there) there.scrollIntoView();
    else if (href === "#") scrollTo(0, 0);
  });
  addEventListener("submit", (event) => event.preventDefault());
})();
