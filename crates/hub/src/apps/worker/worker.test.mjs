// The Workers of a live app with a server: who the front lets in, what passes it, and that the server has no
// way out. `node --test crates/hub/src/apps/worker/worker.test.mjs`
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const text = (name) => readFileSync(new URL(name, import.meta.url), "utf8");
const load = async (name) => (await import(`data:text/javascript,${encodeURIComponent(text(name))}#${Math.random()}`)).default;

const TEAM = "ours.cloudflareaccess.com";
const AUD = "a".repeat(64);
const AT = "https://tally.our-apps.workers.dev";
const rsa = { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]) };
const pair = () => crypto.subtle.generateKey(rsa, true, ["sign", "verify"]);
const [ours, others] = [await pair(), await pair()];
const jwk = { ...(await crypto.subtle.exportKey("jwk", ours.publicKey)), kid: "k1" };
const coded = (value) => Buffer.from(typeof value === "string" ? value : JSON.stringify(value)).toString("base64url");
async function token(says = {}, head = {}, key = ours.privateKey) {
  const now = Math.floor(Date.now() / 1000);
  const body = `${coded({ alg: "RS256", kid: "k1", ...head })}.${coded({ iss: `https://${TEAM}`, aud: [AUD], email: "ann@example.com", iat: now, nbf: now, exp: now + 60, ...says })}`;
  return `${body}.${Buffer.from(await crypto.subtle.sign(rsa.name, key, Buffer.from(body))).toString("base64url")}`;
}

/** An app whose server says back what it was asked. */
async function app({ certs = true, reply } = {}) {
  const front = await load("./front.js");
  const seen = { server: [], files: 0, keys: [] };
  globalThis.fetch = async (url) => {
    seen.keys.push(url);
    return certs ? Response.json({ keys: [{ ...jwk, kid: "old" }, jwk] }) : new Response("", { status: 500 });
  };
  const env = {
    TEAM,
    AUD,
    ASSETS: { fetch: async () => (seen.files++, new Response("<p>page", { headers: { "content-type": "text/html", "cache-control": "public, max-age=0" } })) },
    APP: {
      idFromName: (name) => name,
      get: (id) => ({
        fetch: async (request) => {
          assert.equal(id, "app");
          seen.server.push(request);
          if (reply) return reply(request);
          return new Response(await request.text(), { headers: { "set-cookie": "a=b", "x-total": "1", "x-robots-tag": "all", location: "https://evil.example/", "content-security-policy": "default-src *" } });
        },
      }),
    },
  };
  const ask = (path, init = {}, jwt) => {
    const headers = new Headers(init.headers);
    if (jwt) headers.set("cf-access-jwt-assertion", jwt);
    return front.fetch(new Request(AT + path, { ...init, headers }), env);
  };
  return { ask, seen, env };
}

test("it opens for a person whom Cloudflare signed in, and for nobody else", async () => {
  const { ask, seen, env } = await app();
  const now = Math.floor(Date.now() / 1000);
  const good = await token();
  const [head, says, sign] = good.split(".");
  const bad = {
    "no token": undefined,
    "no token at all": "a.b.c",
    "another key": await token({}, {}, others.privateKey),
    "a key nobody knows": await token({}, { kid: "k9" }),
    "another team": await token({ iss: "https://theirs.cloudflareaccess.com" }),
    "another app": await token({ aud: ["b".repeat(64)] }),
    "no app": await token({ aud: undefined }),
    "over": await token({ exp: now - 1 }),
    "no end": await token({ exp: undefined }),
    "not yet": await token({ nbf: now + 600 }),
    "a program": await token({ email: undefined, common_name: "robot" }),
    "no signature": `${coded({ alg: "none" })}.${says}.`,
    "another way to sign": await token({}, { alg: "HS256" }),
    "changed words": `${head}.${coded({ ...JSON.parse(Buffer.from(says, "base64url")), email: "eve@example.com" })}.${sign}`,
  };
  for (const [what, jwt] of Object.entries(bad)) {
    for (const path of ["/", "/app.js", "/api/count", "/API/count"]) {
      const answer = await ask(path, {}, jwt);
      assert.equal(answer.status, 403, `${what} ${path}`);
      assert.doesNotMatch(await answer.text(), /page/);
    }
  }
  // Other headers that say who somebody is are worth nothing.
  assert.equal((await ask("/", { headers: { "cf-access-authenticated-user-email": "ann@example.com", cookie: `CF_Authorization=${good}` } })).status, 403);
  assert.deepEqual([seen.server.length, seen.files], [0, 0]);
  const page = await ask("/", {}, good);
  assert.deepEqual([page.status, await page.text(), page.headers.get("content-type")], [200, "<p>page", "text/html"]);
  assert.match(page.headers.get("content-security-policy"), /connect-src 'self' data: blob:;.*frame-ancestors 'none'/);
  assert.equal(page.headers.get("cache-control"), "private, no-cache");
  // Its keys were asked for once, at the team's own address.
  assert.deepEqual([...new Set(seen.keys)], [`https://${TEAM}/cdn-cgi/access/certs`]);
  assert.equal(seen.keys.length, 1);
  // Without the two that say whose sign-in counts, it is shut.
  env.AUD = "";
  assert.equal((await ask("/", {}, good)).status, 403);
});

test("it stays shut while nobody can say whose signature that is", async () => {
  const { ask } = await app({ certs: false });
  assert.equal((await ask("/", {}, await token())).status, 403);
});

test("the server hears what a page says, and nothing of who asks", async () => {
  const { ask, seen } = await app();
  const jwt = await token();
  const headers = { "content-type": "application/json", "x-name": "ann", authorization: "Bearer app", cookie: "CF_Authorization=x", "cf-connecting-ip": "1.2.3.4", "x-forwarded-for": "1.2.3.4", "x-laelaps-app": "1", origin: AT, "sec-fetch-site": "same-origin" };
  const answer = await ask("/api/notes?of=ann", { method: "POST", body: '{"a":1}', headers }, jwt);
  assert.deepEqual([answer.status, await answer.text()], [200, '{"a":1}']);
  assert.equal(seen.server[0].url, `${AT}/api/notes?of=ann`);
  assert.deepEqual([...seen.server[0].headers.keys()], ["authorization", "content-type", "x-name"]);
  assert.deepEqual([answer.headers.get("x-total"), answer.headers.get("set-cookie"), answer.headers.get("location"), answer.headers.get("x-robots-tag")], ["1", null, null, "noindex, nofollow, noarchive"]);
  assert.doesNotMatch(answer.headers.get("content-security-policy"), /\*/);
  assert.equal(seen.files, 0);
  await ask("/apis", {}, jwt);
  assert.deepEqual([seen.files, seen.server.length], [1, 1]);
});

test("another site in the same browser gets nothing from it", async () => {
  const { ask, seen } = await app();
  const jwt = await token();
  for (const headers of [{ "sec-fetch-site": "cross-site" }, { "sec-fetch-site": "same-site" }, { origin: "https://evil.example" }, { origin: "null" }]) {
    assert.equal((await ask("/api/add", { method: "POST", body: "1", headers }, jwt)).status, 403);
  }
  assert.equal(seen.server.length, 0);
  // Nor does it load a file, but it may send the person here.
  const from = { "sec-fetch-site": "cross-site" };
  assert.equal((await ask("/data.js", { headers: { ...from, "sec-fetch-mode": "no-cors" } }, jwt)).status, 403);
  assert.equal((await ask("/", { method: "POST", body: "1", headers: { ...from, "sec-fetch-mode": "navigate" } }, jwt)).status, 403);
  assert.equal((await ask("/api/count", { headers: { ...from, "sec-fetch-mode": "navigate" } }, jwt)).status, 403);
  const page = await ask("/", { headers: { ...from, "sec-fetch-mode": "navigate" } }, jwt);
  assert.deepEqual([page.status, page.headers.get("cross-origin-resource-policy")], [200, "same-origin"]);
});

test("no service worker stays in front of it", async () => {
  const { ask, seen } = await app();
  const worker = await ask("/sw.js", { headers: { "service-worker": "script", "sec-fetch-site": "same-origin" } }, await token());
  assert.deepEqual([worker.status, worker.headers.get("content-type"), seen.files], [200, "text/javascript", 0]);
  const on = {};
  let [skipped, gone] = [false, false];
  new Function("self", await worker.text())({ addEventListener: (name, run) => (on[name] = run), skipWaiting: () => (skipped = true), registration: { unregister: () => (gone = true) } });
  on.install();
  on.activate({ waitUntil: () => {} });
  assert.deepEqual([skipped, gone], [true, true]);
});

test("too much at once is refused, and a server that breaks says why in few words", async () => {
  const { ask, seen } = await app({
    reply: () => {
      throw new Error("no\nroom left");
    },
  });
  const jwt = await token();
  assert.equal((await ask("/api/a", { method: "POST", body: "x".repeat(1024 * 1024 + 1) }, jwt)).status, 413);
  assert.equal(seen.server.length, 0);
  const broken = await ask("/api/a", {}, jwt);
  assert.deepEqual([broken.status, await broken.text()], [502, "The app's server failed: noroom left"]);
});

test("the app's own code finds no way out", () => {
  // In a process of its own: what it takes away stays away.
  const code = `
    const made = Object.create(globalThis.WebSocket.prototype);
    await import("data:text/javascript,${encodeURIComponent(text("./sealed.js"))}").then(({ connect }) => { try { connect("a:1"); console.log("out"); } catch { console.log("shut"); } });
    try { globalThis.fetch = () => "mine"; } catch {}
    await fetch("http://127.0.0.1:1/").then(() => console.log("out"), (e) => console.log(e.message));
    try { new WebSocket("ws://127.0.0.1:1/"); console.log("out"); } catch (e) { console.log(e.message); }
    try { new made.constructor("ws://127.0.0.1:1/"); console.log("out"); } catch (e) { console.log(e.message); }
    if ({}.constructor !== Object) console.log("broke Object");
    try { delete globalThis.fetch; } catch {}
    await fetch("http://127.0.0.1:1/").then(() => console.log("out"), (e) => console.log(e.message));`;
  const said = spawnSync(process.execPath, ["--input-type=module", "-e", code], { encoding: "utf8" });
  const words = "An app's server can't reach the internet.";
  assert.deepEqual([said.stdout.trim().split("\n"), said.status], [["shut", words, words, words, words], 0], said.stderr);
});

test("the seal comes before the app's code", () => {
  const imports = text("./server.js").split("\n").filter((line) => /^(import|export \{)/.test(line));
  assert.deepEqual(imports, ['import "./laelaps-sealed.js";', 'export { App } from "./index.js";']);
});
