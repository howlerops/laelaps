#!/usr/bin/env bash
# M7-009: the app's hub tests. Starts a local hub (ui/e2e/hub.sh:
# wrangler dev --local, DEV_FIXTURES=1, random per-run secrets), bootstraps its owner, pairs one
# machine that mints sign-in links, starts the computer for rc.test.tsx (ui/e2e/rcctl.mjs over
# `cli e2e rc-runner`), writes ui/e2e/env.gen.ts and runs `nsh test` in ui/ (its own tests and
# these) one file at a time (one hub, one org). Local only: never deploys and never reaches a real hub.
set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
UI=$REPO/ui
NSH=${NSH:-nsh}
GEN=$UI/e2e/env.gen.ts

free_port() { node -e 'const s=require("net").createServer().listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})'; }
SM_PORT=${SM_PORT:-$(free_port)}
BOOTSTRAP_OWNER_TOKEN=$(od -An -tx1 -N24 /dev/urandom | tr -d ' \n')
ATTACHMENT_SIGNING_KEY=$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')
export SM_PORT BOOTSTRAP_OWNER_TOKEN ATTACHMENT_SIGNING_KEY
BASE=http://127.0.0.1:$SM_PORT

HUB_PID=""
RC_PID=""
LOG=$(mktemp)
RC_DIR=$(mktemp -d)
cleanup() {
  rm -f "$GEN"
  for pid in $RC_PID $HUB_PID; do
    kill -TERM "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  rm -f "$LOG"
  rm -rf "$RC_DIR"
}
trap cleanup EXIT

# M7-009b9: the computer of rc.test.tsx is `cli e2e rc-runner`. Worktrees can share one cargo
# target directory, so the binary cargo reports is copied here and checked for the command.
(cd "$REPO" && cargo build -q -p cli --message-format=json) | node -e '
let out = ""; process.stdin.on("data", (c) => (out += c)).on("end", () => {
  const built = out.split("\n").filter((l) => l.startsWith("{")).map((l) => JSON.parse(l))
    .filter((m) => m.reason === "compiler-artifact" && m.executable && m.target.name === "cli");
  if (!built.length) { console.error("cargo did not report a cli executable"); process.exit(1); }
  require("fs").copyFileSync(built[built.length - 1].executable, process.argv[1]);
});' "$RC_DIR/cli"
chmod +x "$RC_DIR/cli"
probe=$("$RC_DIR/cli" e2e rc-runner </dev/null 2>&1 || true)
if [[ $probe != *"SM_RC_BASE is not set"* ]]; then
  echo "FAIL: the cli binary built here has no rc-runner command" >&2; exit 1
fi

bash "$REPO/ui/e2e/hub.sh" >"$LOG" 2>&1 &
HUB_PID=$!

# A cold wasm build of the hub is the long part.
for _ in $(seq 1 1200); do
  if curl -fsS "$BASE/healthz" >/dev/null 2>&1; then break; fi
  if ! kill -0 "$HUB_PID" 2>/dev/null; then tail -50 "$LOG" >&2; echo "FAIL: the hub did not start" >&2; exit 1; fi
  sleep 1
done
curl -fsS "$BASE/healthz" >/dev/null || { tail -50 "$LOG" >&2; echo "FAIL: the hub did not answer /healthz" >&2; exit 1; }

# M7-009b7: with nsh installed the hub serves the packaged app at / (scripts/hub-assets.sh), every
# file its page names loads from the hub, /pair is the same page, and /sw.js is the service worker.
# SM_EXPECT_APP=0 skips this (nsh built from a checkout without its web runtime packages nothing).
if [[ ${SM_EXPECT_APP:-1} == 1 ]]; then
  SM_BASE_URL=$BASE node --input-type=module -e '
const base = process.env.SM_BASE_URL;
const page = await (await fetch(`${base}/`)).text();
if (!page.includes("id=\"nsh-app\"")) throw new Error(`/ is not the packaged app: ${page.slice(0, 300)}`);
const files = [...page.matchAll(/(?:src|href)="([^"]+)"/g)].map((m) => new URL(m[1], `${base}/`).href);
if (files.length === 0) throw new Error("the app page names no files");
for (const url of files) {
  const reply = await fetch(url);
  const body = await reply.text();
  if (reply.status !== 200 || body.includes("id=\"nsh-app\"") || body.startsWith("{\"error\"")) throw new Error(`${url} answered ${reply.status}`);
}
const pair = await (await fetch(`${base}/pair?code=x`)).text();
if (pair !== page) throw new Error("/pair is not the app page");
const worker = await fetch(`${base}/sw.js`);
if (worker.status !== 200 || !(await worker.text()).includes("addEventListener(\x27push\x27")) throw new Error("/sw.js is not the service worker");
const old = await fetch(`${base}/app/`, { redirect: "manual" });
if (old.status !== 308 || old.headers.get("location") !== "/") throw new Error(`/app/ answered ${old.status}`);
console.log(`the hub serves the app at / and its ${files.length} files`);
' || { grep -iE 'hub-assets|nsh|error' "$LOG" | tail -40 >&2; exit 1; }
fi

SM_RC_BIN=$RC_DIR/cli SM_BASE_URL=$BASE node "$REPO/ui/e2e/rcctl.mjs" "$RC_DIR/port" &
RC_PID=$!
for _ in $(seq 1 50); do [[ -s $RC_DIR/port ]] && break; sleep 0.1; done
[[ -s $RC_DIR/port ]] || { echo "FAIL: rcctl did not start" >&2; exit 1; }
RC_URL=http://127.0.0.1:$(cat "$RC_DIR/port")

# The target the tests run on (`--target web|tui|...`; none: headless), for tests that can only
# answer the system's own dialogs headless (app.onPick).
TARGET=headless
prev=
for arg in "$@"; do
  [[ $prev == --target ]] && TARGET=$arg
  [[ $arg == --target=* ]] && TARGET=${arg#--target=}
  prev=$arg
done

SM_RC_URL=$RC_URL SM_TARGET=$TARGET SM_BASE_URL=$BASE GEN=$GEN EXAMPLES=$REPO/crates/protocol/schemas/turn-event/examples node --input-type=module -e '
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
const base = process.env.SM_BASE_URL;
const call = async (method, path, { token, body } = {}) => {
  const headers = {};
  if (token) headers.authorization = `Bearer ${token}`;
  if (body !== undefined) headers["content-type"] = "application/json";
  const reply = await fetch(`${base}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const text = await reply.text();
  return { status: reply.status, body: text ? JSON.parse(text) : null };
};
const boot = await call("POST", "/v1/auth/bootstrap", {
  token: process.env.BOOTSTRAP_OWNER_TOKEN,
  body: { org_name: "UI Test Org", user_name: "UI Owner" },
});
if (boot.status !== 201) throw new Error(`bootstrap answered ${boot.status}`);
const ownerToken = boot.body.session.token;
const start = await call("POST", "/v1/devices/code", { body: {} });
if (start.status !== 200) throw new Error(`devices/code answered ${start.status}`);
const approved = await call("POST", "/v1/devices/approve", { token: ownerToken, body: { user_code: start.body.user_code, name: "minter" } });
if (approved.status !== 200) throw new Error(`devices/approve answered ${approved.status}`);
const granted = await call("POST", "/v1/devices/token", { body: { device_code: start.body.device_code } });
if (granted.status !== 200) throw new Error(`devices/token answered ${granted.status}`);
// Members signed in through GitHub (the mock, ui/e2e/ghmock.mjs) for members.test.tsx:
// the owner invites each login, then the PKCE flow runs without a browser.
const { createHash, randomBytes } = await import("node:crypto");
const githubSession = async (prefix, role) => {
  const account = { login: `${prefix}-${randomBytes(4).toString("hex")}`, id: 1_000_000 + Math.floor(Math.random() * 900_000_000) };
  const invited = await call("POST", "/v1/invites", { token: ownerToken, body: { github_login: account.login, role } });
  if (invited.status !== 201) throw new Error(`invite answered ${invited.status}`);
  const verifier = randomBytes(32).toString("base64url");
  const challenge = createHash("sha256").update(verifier).digest("base64url");
  const state = randomBytes(16).toString("base64url");
  const redirectUri = `${base}/auth/github/callback`;
  const query = new URLSearchParams({ redirect_uri: redirectUri, code_challenge: challenge, code_challenge_method: "S256", state });
  const authorize = await fetch(`${base}/v1/auth/github/authorize?${query}`, { redirect: "manual" });
  if (authorize.status !== 302) throw new Error(`authorize answered ${authorize.status}`);
  const hubState = new URL(authorize.headers.get("location")).searchParams.get("state");
  const callback = await fetch(`${base}/auth/github/callback?${new URLSearchParams({ code: `ghcode.${account.login}.${account.id}`, state: hubState })}`, { redirect: "manual" });
  if (callback.status !== 302) throw new Error(`callback answered ${callback.status}`);
  const returned = new URLSearchParams(new URL(callback.headers.get("location")).hash.split("?")[1] || "");
  if (returned.get("state") !== state) throw new Error("the hub did not echo the state");
  const token = await call("POST", "/v1/auth/github/token", { body: { code: returned.get("code"), code_verifier: verifier, redirect_uri: redirectUri } });
  if (token.status !== 201) throw new Error(`github token answered ${token.status}`);
  return { login: account.login, session: token.body };
};
const members = {
  admin: await githubSession("ui-adm", "admin"),
  member: await githubSession("ui-mem", "member"),
  removable: await githubSession("ui-rem", "member"),
  viewer: await githubSession("ui-view", "viewer"),
};
const examples = {};
for (const file of readdirSync(process.env.EXAMPLES)) {
  if (file.endsWith(".json")) examples[file.slice(0, -5)] = JSON.parse(readFileSync(`${process.env.EXAMPLES}/${file}`, "utf8"));
}
const env = { target: process.env.SM_TARGET, rc: process.env.SM_RC_URL, base, ownerToken, minter: granted.body.credential, minterId: granted.body.machine_id, examples, members };
writeFileSync(process.env.GEN, `// Written by ui/e2e/run.sh for one run; never committed.\nexport const env: any = ${JSON.stringify(env)};\n`);
'

cd "$UI"
"$NSH" test . --jobs 1 "$@"
