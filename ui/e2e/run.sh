#!/usr/bin/env bash
# M7-009: the app's hub tests. Starts a local hub (ui/e2e/hub.sh:
# wrangler dev --local, DEV_FIXTURES=1, random per-run secrets, a made-up SIGNIN_EMAIL), bootstraps
# its owner and gives it that address by one email sign-in, issues the members' sessions, starts
# the computer for rc.test.tsx (ui/e2e/rcctl.mjs over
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
# The one address the email sign-in lets in (made up, never a real one).
SIGNIN_EMAIL=ui-owner@example.com
export SM_PORT BOOTSTRAP_OWNER_TOKEN ATTACHMENT_SIGNING_KEY SIGNIN_EMAIL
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
# So can the computer of ideas.test.tsx, `sm rc` itself (IDEA-005).
built() {
  (cd "$REPO" && cargo build -q -p "$1" --bin "$2" --message-format=json) | node -e '
let out = ""; process.stdin.on("data", (c) => (out += c)).on("end", () => {
  const built = out.split("\n").filter((l) => l.startsWith("{")).map((l) => JSON.parse(l))
    .filter((m) => m.reason === "compiler-artifact" && m.executable && m.target.name === process.argv[2]);
  if (!built.length) { console.error("cargo did not report the executable"); process.exit(1); }
  require("fs").copyFileSync(built[built.length - 1].executable, process.argv[1]);
});' "$RC_DIR/$2" "$2"
  chmod +x "$RC_DIR/$2"
}
built cli cli
built runner sm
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
# file its page names loads from the hub, /signin and /device are the same page, and /sw.js is the
# service worker.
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
for (const path of ["/signin", "/device?user_code=ABCD-EFGH"]) {
  if ((await (await fetch(`${base}${path}`)).text()) !== page) throw new Error(`${path} is not the app page`);
}
const worker = await fetch(`${base}/sw.js`);
if (worker.status !== 200 || !(await worker.text()).includes("addEventListener(\x27push\x27")) throw new Error("/sw.js is not the service worker");
const old = await fetch(`${base}/app/`, { redirect: "manual" });
if (old.status !== 308 || old.headers.get("location") !== "/") throw new Error(`/app/ answered ${old.status}`);
console.log(`the hub serves the app at / and its ${files.length} files`);
' || { grep -iE 'hub-assets|nsh|error' "$LOG" | tail -40 >&2; exit 1; }
fi

SM_RC_BIN=$RC_DIR/cli SM_BIN=$RC_DIR/sm SM_BASE_URL=$BASE node "$REPO/ui/e2e/rcctl.mjs" "$RC_DIR/port" &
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
// The first email sign-in gives the bootstrap owner (who has no email) the allowed address.
const started = await call("POST", "/v1/auth/email/start", { body: { email: process.env.SIGNIN_EMAIL } });
if (started.status !== 202 || !started.body.link) throw new Error(`email/start answered ${started.status}`);
const token = new URL(started.body.link).hash.replace(/^#token=/, "");
const linked = await call("POST", "/v1/auth/email/redeem", { body: { token } });
if (linked.status !== 201 || linked.body.user.id !== boot.body.user.id) throw new Error(`email/redeem answered ${linked.status}`);
// The members of members.test.tsx: sessions the owner issues (POST /v1/auth/sessions), in the shape
// the app stores.
const { randomBytes } = await import("node:crypto");
const memberSession = async (prefix, role) => {
  const name = `${prefix}-${randomBytes(4).toString("hex")}`;
  const issued = await call("POST", "/v1/auth/sessions", { token: ownerToken, body: { role, display_name: name } });
  if (issued.status !== 201) throw new Error(`auth/sessions answered ${issued.status}`);
  const b = issued.body;
  const session = { token: b.session.token, expires_at: b.session.expires_at, user: b.user, org: { id: b.org_id, name: boot.body.org.name }, role: b.role };
  return { name, session };
};
const members = {
  admin: await memberSession("ui-adm", "admin"),
  member: await memberSession("ui-mem", "member"),
  removable: await memberSession("ui-rem", "member"),
  viewer: await memberSession("ui-view", "viewer"),
};
const examples = {};
for (const file of readdirSync(process.env.EXAMPLES)) {
  if (file.endsWith(".json")) examples[file.slice(0, -5)] = JSON.parse(readFileSync(`${process.env.EXAMPLES}/${file}`, "utf8"));
}
const env = { target: process.env.SM_TARGET, rc: process.env.SM_RC_URL, base, ownerToken, signinEmail: process.env.SIGNIN_EMAIL, examples, members };
writeFileSync(process.env.GEN, `// Written by ui/e2e/run.sh for one run; never committed.\nexport const env: any = ${JSON.stringify(env)};\n`);
'

cd "$UI"
# SM_UI_TESTS: one file of them, while you work on it.
"$NSH" test "${SM_UI_TESTS:-.}" --jobs 1 "$@"

# UX-005: mods from a real UI folder. The app reads only `~/.config/laelaps/ui` (nsh.json's
# fs grant), and a folder there would replace the hub's profile for the tests above, so the folder
# lives under a temporary HOME for e2e/mods.test.tsx alone: the example timer mod, then the same in
# safe mode. nsh, cargo and rustup keep the real home's installs.
REAL_HOME=$HOME
# Its real path: nsh compares the folder it reads, resolved, with `${homeDir}` as HOME says it, so a
# HOME through a symlink (macOS's /var → /private/var) would read as outside the grant.
MODS_HOME=$(cd "$RC_DIR" && pwd -P)/home
mkdir -p "$MODS_HOME/.config/laelaps/ui/mods/sidebar.row.trailing"
cp "$REPO/crates/runner/assets/mods/timer.js" "$MODS_HOME/.config/laelaps/ui/mods/sidebar.row.trailing/timer.js"
cp "$GEN" "$RC_DIR/env.gen.ts"
for safe in false true; do
  # SM_MODS_SHOT: where the terminal test saves its screen (nsh-tui-cells JSON), if anywhere.
  { cat "$RC_DIR/env.gen.ts"; echo "env.mods = { safe: $safe, shot: \"${SM_MODS_SHOT:-}\" };"; } >"$GEN"
  LAELAPS_UI_SAFE=$([[ $safe == true ]] && echo 1 || echo 0) \
    HOME=$MODS_HOME NSH_HOME=${NSH_HOME:-$REAL_HOME/.nsh} CARGO_HOME=${CARGO_HOME:-$REAL_HOME/.cargo} RUSTUP_HOME=${RUSTUP_HOME:-$REAL_HOME/.rustup} \
    "$NSH" test e2e/mods.test.tsx --jobs 1 "$@"
done
