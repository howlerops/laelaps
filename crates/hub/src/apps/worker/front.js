// The Worker at the address of a live app that has a server (cloudflare.rs, `front`). It is ours: the app's
// own code never runs in here. People sign in with Cloudflare before anything gets this far, and this
// checks it once more, so an app that keeps things stays shut when somebody switches that sign-in off.
//
// Its bindings: ASSETS, the app's files; APP, the object its server runs in, in a Worker without an
// address; TEAM and AUD, whose sign-in counts, and for what.

const BODY_MAX = 1024 * 1024;
const KEYS_MS = 60 * 60 * 1000;
const AGAIN_MS = 30 * 1000;
// What a page may send to the server and what may come back, besides `x-…`: as in a preview
// (crates/app-worker/src/server.rs).
const SENT = ["accept", "accept-language", "authorization", "content-type", "if-none-match"];
const KEPT = ["content-type", "content-language", "etag", "retry-after"];
const OURS = ["x-laelaps", "x-sm-", "x-forwarded", "x-real-ip", "x-frame-options", "x-robots-tag", "x-content-type-options", "x-dns-prefetch-control"];
const passes = (name, known) => known.includes(name) || (name.startsWith("x-") && !OURS.some((ours) => name.startsWith(ours)));

// The page may load and call its own address alone, so what somebody typed doesn't leave through it.
const POLICY =
  "default-src 'self' data: blob:; script-src 'self' blob: 'unsafe-inline' 'unsafe-eval' 'wasm-unsafe-eval'; " +
  "style-src 'self' 'unsafe-inline'; connect-src 'self' data: blob:; worker-src 'self' blob:; frame-src 'none'; " +
  "object-src 'none'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'";
const HEADERS = {
  "content-security-policy": POLICY,
  "connection-allowlist": "(response-origin)",
  "cross-origin-resource-policy": "same-origin",
  "referrer-policy": "no-referrer",
  "x-content-type-options": "nosniff",
  "x-dns-prefetch-control": "off",
  "x-robots-tag": "noindex, nofollow, noarchive",
};

const bytes = (part) => Uint8Array.from(atob(part.replaceAll("-", "+").replaceAll("_", "/")), (c) => c.charCodeAt(0));
const read = (part) => JSON.parse(new TextDecoder().decode(bytes(part)));

let keys = { at: 0, all: [] };
/** Cloudflare's public key `kid` for the team. It changes them every few weeks. */
async function key(team, kid) {
  const known = () => keys.all.find((one) => one.kid === kid);
  const age = Date.now() - keys.at;
  if (age > KEYS_MS || (!known() && age > AGAIN_MS)) {
    const found = await fetch(`https://${team}/cdn-cgi/access/certs`);
    if (found.ok) keys = { at: Date.now(), all: (await found.json()).keys ?? [] };
  }
  return known();
}

/** Whether Cloudflare says that a person signed in for this. */
async function signedIn(request, { TEAM, AUD }) {
  const parts = (request.headers.get("cf-access-jwt-assertion") ?? "").split(".");
  if (parts.length !== 3 || !TEAM || !AUD) return false;
  try {
    const [head, says] = [read(parts[0]), read(parts[1])];
    const now = Date.now() / 1000;
    if (head.alg !== "RS256" || says.iss !== `https://${TEAM}` || ![says.aud].flat().includes(AUD)) return false;
    if (!(says.exp > now) || says.nbf > now + 60) return false;
    // A person, and not a program with a token of its own.
    if (typeof says.email !== "string" || !says.email) return false;
    const jwk = await key(TEAM, head.kid);
    if (!jwk) return false;
    const rsa = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" };
    const known = await crypto.subtle.importKey("jwk", { kty: jwk.kty, n: jwk.n, e: jwk.e }, rsa, false, ["verify"]);
    return await crypto.subtle.verify(rsa, known, bytes(parts[2]), new TextEncoder().encode(`${parts[0]}.${parts[1]}`));
  } catch {
    return false;
  }
}

const plain = (status, words) => new Response(words, { status, headers: { ...HEADERS, "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" } });

/** Whether another site asks, which has the person's sign-in too when it is open in the same browser. It may
 * send them here, and nothing else. */
function foreign(request, url, api) {
  const from = request.headers.get("sec-fetch-site");
  const origin = request.headers.get("origin");
  const leads = !api && request.method === "GET" && request.headers.get("sec-fetch-mode") === "navigate";
  return ((from && from !== "same-origin" && from !== "none") || (origin && origin !== url.origin)) && !leads;
}

// What a browser gets that asks for a service worker. One would outlive the version it came with, and answer
// in place of later ones and of Undo, without the headers above. This one only takes itself away, and with
// it one that an earlier version left.
const NO_WORKER =
  'self.addEventListener("install", () => self.skipWaiting()); self.addEventListener("activate", (event) => event.waitUntil(self.registration.unregister()));';

/** The app's server, which is told nothing of who asks. */
async function served(request, url, env) {
  if (!env.APP) return plain(404, "This app has no server.");
  const reads = request.method === "GET" || request.method === "HEAD";
  const tooMuch = () => plain(413, "An app takes 1 MB at once, and this was more.");
  if (Number(request.headers.get("content-length")) > BODY_MAX) return tooMuch();
  const body = reads ? undefined : await request.arrayBuffer();
  if (body && body.byteLength > BODY_MAX) return tooMuch();
  const headers = new Headers([...request.headers].filter(([name]) => passes(name, SENT)));
  try {
    const app = env.APP.get(env.APP.idFromName("app"));
    const reply = await app.fetch(new Request(url, { method: request.method, headers, body, redirect: "manual" }));
    const back = new Headers([...reply.headers].filter(([name]) => passes(name, KEPT)));
    back.set("cache-control", "no-store");
    for (const [name, value] of Object.entries(HEADERS)) back.set(name, value);
    return new Response(reply.body, { status: reply.status, headers: back });
  } catch (error) {
    const why = String(error?.message ?? error).replace(/\p{Cc}/gu, "").slice(0, 500);
    return plain(502, `The app's server failed: ${why}`);
  }
}

export default {
  async fetch(request, env) {
    if (!(await signedIn(request, env))) return plain(403, "This app is closed. Its sign-in isn't on.");
    const url = new URL(request.url);
    const api = /^\/api(\/|$)/.test(url.pathname);
    if (foreign(request, url, api)) return plain(403, "This app answers its own pages alone.");
    if (request.headers.has("service-worker")) return new Response(NO_WORKER, { headers: { ...HEADERS, "content-type": "text/javascript", "cache-control": "no-store" } });
    if (api) return served(request, url, env);
    const file = await env.ASSETS.fetch(request);
    const headers = new Headers(file.headers);
    for (const [name, value] of Object.entries(HEADERS)) headers.set(name, value);
    // Kept in this browser alone, and asked for again each time.
    headers.set("cache-control", "private, no-cache");
    return new Response(file.body, { status: file.status, headers });
  },
};
