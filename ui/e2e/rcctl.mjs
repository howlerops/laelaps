// M7-009b9: the computer for ui/e2e/rc.test.tsx. A test file has no processes or sockets of its
// own, so ui/e2e/run.sh starts this small loopback server beside the hub, and the test reaches it
// through Bridge.tsx as it reaches the hub. It starts `cli e2e rc-runner` (the interactive
// `sm --rc` session: TUI session, bridge, acp-mock, the runner's tunnel client through a TCP proxy
// it can cut) and passes lines to its stdin, one `ok`/`error` answer each. It also does the two
// things the test cannot do through a fetch: upload a photo's bytes for the targets where nsh
// answers no file picker, and read the hub's log of a thread over its WebSocket.
//
//   node ui/e2e/rcctl.mjs <port-file>   (SM_RC_BIN: the cli binary; SM_BIN: `sm`; SM_BASE_URL: the hub)
//
// POST /start {machine_id, credential, title} -> {thread_id}
// POST /ask   {line}                          -> {value} | {error}
// POST /photo {token, thread, text}           -> {status}   (a PNG, then a prompt with it)
// POST /log   {token, thread}                 -> {events}
// POST /serve {machine_id, credential}        -> {}         (`sm rc` with a scripted Teumi, IDEA-005)
// POST /slow  {path, ms}                      -> {base}     (the hub, whose answers to a GET of `path`, a pattern, come `ms` later)
// POST /line  {base, live, ms}                 -> {}         (the page's live line through that `slow` hub: see `lines`)
// Loopback only, and only for the tests: never part of the app or the hub.
import { spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer, request } from "node:http";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const BIN = process.env.SM_RC_BIN;
const BASE = process.env.SM_BASE_URL;
if (!BIN || !BASE) throw new Error("SM_RC_BIN and SM_BASE_URL are needed");

// The 8-byte PNG signature, an IHDR chunk and a pixel: what the bridge accepts as an image (the
// bytes of rc.rs and the retired web/tests/rc.spec.js).
export const PNG = Buffer.from("89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489", "hex");

let child = null;
let stderr = "";
const waiting = [];

function start({ machine_id, credential, title }) {
  if (child) throw new Error("the computer is already running");
  child = spawn(BIN, ["e2e", "rc-runner"], {
    env: { ...process.env, SM_RC_BASE: BASE, SM_RC_MACHINE: machine_id, SM_RC_CREDENTIAL: credential, SM_RC_TITLE: title },
    stdio: ["pipe", "pipe", "pipe"],
  });
  child.stderr.on("data", (chunk) => {
    stderr = (stderr + chunk).slice(-8000);
  });
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`rc-runner was not ready in 120 s: ${stderr}`)), 120_000);
    child.on("exit", (code) => {
      clearTimeout(timer);
      reject(new Error(`rc-runner exited (${code}): ${stderr}`));
      for (const waiter of waiting.splice(0)) waiter(`error rc-runner exited (${code})`);
      child = null;
    });
    createInterface({ input: child.stdout }).on("line", (line) => {
      if (line.startsWith("ready ")) {
        clearTimeout(timer);
        resolve(JSON.parse(line.slice(6)));
      } else if (line.startsWith("ok ") || line.startsWith("error ")) {
        waiting.shift()?.(line);
      }
    });
  });
}

function ask(line) {
  if (!child) return Promise.resolve({ error: "the computer is not running" });
  return new Promise((resolve) => {
    waiting.push((answer) =>
      resolve(answer.startsWith("ok ") ? { value: JSON.parse(answer.slice(3)) } : { error: answer.replace(/^error /, "") }),
    );
    child.stdin.write(`${line}\n`);
  });
}

let served = null;

/** Somebody's computer with Teumi on it: `sm rc` itself, in a folder of its own that it trusts, where
 * the only agent on PATH is ui/e2e/teumi-mock.mjs. */
function serve({ machine_id, credential }) {
  if (served) throw new Error("the computer is already running");
  const home = mkdtempSync(join(tmpdir(), "teumi-"));
  const [bin, ideas] = [join(home, "bin"), join(home, "ideas")];
  mkdirSync(bin);
  mkdirSync(ideas);
  symlinkSync(fileURLToPath(new URL("teumi-mock.mjs", import.meta.url)), join(bin, "teumi"));
  symlinkSync(process.execPath, join(bin, "node"));
  const login = join(home, "credential.json");
  writeFileSync(login, JSON.stringify({ hub: BASE, machine_id, credential }), { mode: 0o600 });
  const env = { PATH: `${bin}:/usr/bin:/bin`, HOME: home, SM_CREDENTIAL_FILE: login, SM_STATE_DIR: join(home, "state") };
  const trusted = spawnSync(process.env.SM_BIN, ["trust", ideas], { env });
  if (trusted.status !== 0) throw new Error(`sm trust: ${trusted.stderr}`);
  served = spawn(process.env.SM_BIN, ["rc"], { env, cwd: ideas, stdio: ["ignore", "inherit", "inherit"] });
  served.on("exit", () => {
    served = null;
    rmSync(home, { recursive: true, force: true });
  });
  return {};
}

async function call(method, path, token, body, key) {
  const headers = { authorization: `Bearer ${token}` };
  if (body !== undefined) headers["content-type"] = "application/json";
  if (key) headers["idempotency-key"] = key;
  const reply = await fetch(`${BASE}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const text = await reply.text();
  return { status: reply.status, body: text ? JSON.parse(text) : null };
}

/** What the app does with a picked photo (ui/attachments.ts), for targets with no pick handler. */
async function photo({ token, thread, text }) {
  const id = randomBytes(8).toString("hex");
  const created = await call("POST", "/v1/attachments", token, { name: "photo.png", mime_type: "image/png", size: PNG.length }, `idk-up-${id}`);
  if (created.status !== 201 && created.status !== 200) return { status: created.status, body: created.body };
  const put = await fetch(created.body.upload_url, { method: "PUT", headers: { "content-type": "image/png" }, body: PNG });
  if (!put.ok) return { status: put.status };
  const parts = [{ type: "text", text }, created.body.part];
  const sent = await call("POST", `/v1/threads/${thread}/prompts`, token, { task_id: `tk-${id}`, parts }, `idk-${id}`);
  return { status: sent.status, body: sent.body };
}

/** The hub's log of a thread: a fresh subscription from seq 0, read to `live`. */
async function log({ token, thread }) {
  const ticket = await call("POST", `/v1/threads/${thread}/subscribe-ticket`, token);
  if (ticket.status !== 200 && ticket.status !== 201) throw new Error(`subscribe-ticket answered ${ticket.status}`);
  const url = new URL(`/v1/threads/${thread}/subscribe`, BASE);
  url.protocol = "ws:";
  url.search = new URLSearchParams({ after: "0", ticket: ticket.body.ticket }).toString();
  const socket = new WebSocket(url);
  const events = [];
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("the replay did not reach live")), 20_000);
    socket.addEventListener("error", () => reject(new Error("replay socket error")));
    socket.addEventListener("message", (message) => {
      const frame = JSON.parse(message.data);
      if (frame.type === "event") events.push(frame.envelope);
      if (frame.type === "live") {
        clearTimeout(timer);
        resolve();
      }
    });
  });
  socket.close();
  return { events };
}

/** The live line of an idea's page through each slow hub: `on` passes it, `slow` opens it `ms` late, `cut`
 * closes what is open and lets none open, `dead` passes nothing more and closes nothing, and `deaf` still
 * brings the room what is said and brings nothing back. */
const lines = new Map();
function line({ base, live, ms = 0 }) {
  const now = lines.get(base);
  if (!now) throw new Error(`no slow hub at ${base}`);
  Object.assign(now, { live, ms });
  if (live === "cut") for (const socket of now.open) socket.destroy();
  if (live === "dead" || live === "deaf") for (const socket of now.open) socket.emit("dead", live === "deaf");
  return {};
}

/** Everything goes to the hub and back as it is, its WebSockets too; only what `path` matches is held. */
function slow({ path = "^$", ms = 0 }) {
  const hub = new URL(BASE);
  const held = new RegExp(path);
  const own = { live: "on", ms: 0, open: new Set() };
  const proxy = createServer((req, res) => {
    const up = request({ host: hub.hostname, port: hub.port, path: req.url, method: req.method, headers: req.headers }, (reply) => {
      const pass = () => (res.writeHead(reply.statusCode, reply.headers), reply.pipe(res));
      if (req.method === "GET" && held.test(req.url)) setTimeout(pass, ms);
      else pass();
    });
    up.on("error", () => res.destroy());
    req.pipe(up);
  });
  proxy.on("upgrade", async (req, socket, head) => {
    const page = /\/live\?/.test(req.url);
    socket.on("error", () => {});
    if (page) {
      own.open.add(socket);
      socket.on("close", () => own.open.delete(socket));
      if (own.live === "slow") await new Promise((resolve) => setTimeout(resolve, own.ms));
      if (own.live === "cut") return socket.destroy();
    }
    const up = connect(Number(hub.port), hub.hostname, () => {
      const headers = Object.entries(req.headers).map(([name, value]) => `${name}: ${value}`);
      up.write(`${req.method} ${req.url} HTTP/1.1\r\n${headers.join("\r\n")}\r\n\r\n`);
      up.write(head);
      up.pipe(socket).pipe(up);
    });
    up.on("error", () => socket.destroy());
    socket.on("close", () => up.destroy());
    socket.on("dead", (deaf) => {
      up.unpipe(socket);
      up.resume();
      if (deaf) return;
      socket.unpipe(up);
      socket.resume();
    });
  });
  return new Promise((resolve) =>
    proxy.listen(0, "127.0.0.1", () => {
      const base = `http://127.0.0.1:${proxy.address().port}`;
      lines.set(base, own);
      resolve({ base });
    }),
  );
}

const routes = { "/start": start, "/ask": ({ line }) => ask(line), "/photo": photo, "/log": log, "/serve": serve, "/slow": slow, "/line": line };

const server = createServer(async (req, res) => {
  // The browser run's page is on nsh's dev server, another loopback origin.
  res.setHeader("access-control-allow-origin", "*");
  res.setHeader("access-control-allow-headers", "content-type");
  res.setHeader("access-control-allow-methods", "POST");
  if (req.method === "OPTIONS") return res.writeHead(204).end();
  const route = routes[req.url];
  if (req.method !== "POST" || !route) return res.writeHead(404).end();
  let raw = "";
  for await (const chunk of req) raw += chunk;
  try {
    const answer = await route(raw ? JSON.parse(raw) : {});
    res.writeHead(200, { "content-type": "application/json" }).end(JSON.stringify(answer));
  } catch (error) {
    res.writeHead(500, { "content-type": "application/json" }).end(JSON.stringify({ error: String(error?.message ?? error) }));
  }
});

function stop() {
  if (child) {
    child.stdin.end("quit\n");
    const running = child;
    setTimeout(() => running.kill("SIGKILL"), 5000).unref();
  }
  served?.kill("SIGTERM");
  server.close();
}
process.on("SIGTERM", () => {
  stop();
  setTimeout(() => process.exit(0), 5500).unref();
});

server.listen(0, "127.0.0.1", () => {
  writeFileSync(process.argv[2], String(server.address().port));
});
