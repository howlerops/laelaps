// Takes the ways out to the network from a live app's server, as in its preview. There Cloudflare itself
// shuts it off; a Worker on the free plan can't be, so here it is this module's work, and weaker.
const words = "An app's server can't reach the internet.";
async function fetch() {
  throw new TypeError(words);
}
function shut() {
  throw new TypeError(words);
}
function close(from, out) {
  for (let on = from; on && on !== Object.prototype && on !== globalThis.EventTarget?.prototype; on = Object.getPrototypeOf(on)) {
    for (const [name, value] of Object.entries(out)) {
      if (Object.hasOwn(on, name)) Object.defineProperty(on, name, { value, writable: false, configurable: false });
    }
  }
}
// One end of a pair of sockets knows what it was made by.
for (const name of ["WebSocket", "EventSource"]) if (globalThis[name]?.prototype) close(globalThis[name].prototype, { constructor: shut });
close(globalThis, { fetch, WebSocket: shut, EventSource: shut });
if (globalThis.navigator) close(globalThis.navigator, { sendBeacon: shut });
/** In place of what `cloudflare:sockets` has. */
export const connect = shut;
