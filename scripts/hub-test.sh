#!/usr/bin/env bash
# M2-001: build the hub Worker, apply the local D1 migrations, run it under
# `wrangler dev --local --test-scheduled` on a free port, wait for /healthz, then run one
# integration test (crates/hub/tests/<name>.rs) with HUB_URL set. wrangler is always stopped
# (trap; the whole process group, workerd included, is killed).
#
# Local only. Never runs `wrangler deploy`, `wrangler login` or anything `--remote`.
#   bash scripts/hub-test.sh smoke
# HUB_DEV_FIXTURES=0 starts the hub without DEV_FIXTURES at all (the var is not passed, and the
# top-level [vars] of wrangler.toml does not define it), for the tests that check the 404s:
#   HUB_DEV_FIXTURES=0 bash scripts/hub-test.sh smoke
set -euo pipefail

name=${1:?usage: scripts/hub-test.sh <test-name>, e.g. smoke}
[[ $name =~ ^[a-z0-9_-]+$ ]] || { echo "FAIL: bad test name: $name" >&2; exit 2; }

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
HUB_DIR=$REPO/crates/hub
[[ -f $HUB_DIR/tests/$name.rs ]] || { echo "FAIL: no such test: crates/hub/tests/$name.rs" >&2; exit 2; }

# CI-002: the wasm32 build goes to a target dir keyed by this worktree's root (wasm-<hash> under the
# shared CARGO_TARGET_DIR), so two worktrees never share hub wasm artifacts. Only worker-build and the
# wrangler dev that reruns the [build] command use it. The native cargo test below keeps the shared dir.
SHARED_TARGET_DIR=${CARGO_TARGET_DIR:-$REPO/target}
WASM_TARGET_DIR=$SHARED_TARGET_DIR/wasm-$(printf '%s' "$REPO" | sha256sum | cut -c1-16)

# RUSTFLAGS (lld) is for the native target only. `strip` breaks worker-build 0.8.7
# (docs/spikes/cloudflare.md caveat 2), so it stays off.
unset RUSTFLAGS RUSTC_WRAPPER
export CARGO_PROFILE_RELEASE_STRIP=false
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export WRANGLER_SEND_METRICS=false
# 1 (default): the hub has DEV_FIXTURES=1. 0: it has no DEV_FIXTURES at all.
HUB_DEV_FIXTURES=${HUB_DEV_FIXTURES:-1}
case $HUB_DEV_FIXTURES in
  0|1) ;;
  *) echo "FAIL: HUB_DEV_FIXTURES must be 0 or 1, got $HUB_DEV_FIXTURES" >&2; exit 2 ;;
esac
dev_fixtures_args=()
if [[ $HUB_DEV_FIXTURES == 1 ]]; then dev_fixtures_args=(--var DEV_FIXTURES:1); fi

fail() { echo "FAIL: $*" >&2; exit 1; }

STATE=$(mktemp -d)
LOG=$STATE/wrangler.log
WRANGLER_PID=""
# wrangler's bundling scratch (crates/hub/.wrangler) is removed on exit when this run created it.
scratch_created=0
[[ -e $HUB_DIR/.wrangler ]] || scratch_created=1
FLOWS_DIR=$(cd "$HUB_DIR/../flows-worker" && pwd)
flows_scratch_created=0
[[ -e $FLOWS_DIR/.wrangler ]] || flows_scratch_created=1
A2A_DIR=$(cd "$HUB_DIR/../a2a-worker" && pwd)
a2a_scratch_created=0
[[ -e $A2A_DIR/.wrangler ]] || a2a_scratch_created=1
DESK_DIR=$(cd "$HUB_DIR/../desk-worker" && pwd)
desk_scratch_created=0
[[ -e $DESK_DIR/.wrangler ]] || desk_scratch_created=1
PAGE_DIR=$(cd "$HUB_DIR/../page-worker" && pwd)
page_scratch_created=0
[[ -e $PAGE_DIR/.wrangler ]] || page_scratch_created=1
SKETCH_DIR=$(cd "$HUB_DIR/../sketch-worker" && pwd)
sketch_scratch_created=0
[[ -e $SKETCH_DIR/.wrangler ]] || sketch_scratch_created=1
# APP-003: the apps test has the app Worker beside the hub in the same way.
if [[ $name == apps ]]; then
  SKETCH_DIR=$(cd "$HUB_DIR/../app-worker" && pwd)
  sketch_scratch_created=0
  [[ -e $SKETCH_DIR/.wrangler ]] || sketch_scratch_created=1
fi
SKETCH_PID=""

# As in a deploy: deploy-hub.yml's wrangler-action runs `npm i wrangler` in each Worker's directory and
# leaves a package.json there, which wasm-bindgen reads for a crate that imports a JavaScript file of its
# own. worker-build then stops (Dec 31, #229: green here, and it failed in the deploy). So every Worker is
# built here beside such a file too.
made_package_json=()
like_a_deploy() {
  local dir
  for dir in "$HUB_DIR" "$FLOWS_DIR" "$A2A_DIR" "$DESK_DIR" "$PAGE_DIR" "$SKETCH_DIR"; do
    [[ ! -e $dir/package.json ]] || continue
    made_package_json+=("$dir/package.json")
    printf '{\n  "dependencies": {\n    "wrangler": "^4.154.0"\n  }\n}\n' >"$dir/package.json"
  done
}

stop_wrangler() {
  local pid=$1
  [[ -n $pid ]] || return 0
  kill -TERM -- "-$pid" 2>/dev/null || true
  # Give the group 5 s to exit, then SIGKILL it. The watchdog is a subshell, not part of the group.
  ( sleep 5; kill -KILL -- "-$pid" 2>/dev/null || true ) &
  local dog=$!
  wait "$pid" 2>/dev/null || true
  kill "$dog" 2>/dev/null || true
  wait "$dog" 2>/dev/null || true
  kill -KILL -- "-$pid" 2>/dev/null || true
}

cleanup() {
  local status=$?
  trap - EXIT INT TERM
  if [[ -n ${RESTART_WATCHER:-} ]]; then kill "$RESTART_WATCHER" 2>/dev/null || true; wait "$RESTART_WATCHER" 2>/dev/null || true; fi
  if [[ -f $STATE/wrangler.pid ]]; then WRANGLER_PID=$(cat "$STATE/wrangler.pid"); fi
  stop_wrangler "$SKETCH_PID"
  stop_wrangler "$WRANGLER_PID"
  if (( status != 0 )) && [[ -f $LOG ]]; then
    echo "---- wrangler log (tail) ----" >&2
    tail -n 60 "$LOG" >&2 || true
    if [[ -f $STATE/sketch.log ]]; then tail -n 40 "$STATE/sketch.log" >&2 || true; fi
  fi
  if (( scratch_created )); then rm -rf "$HUB_DIR/.wrangler"; fi
  if (( flows_scratch_created )); then rm -rf "$FLOWS_DIR/.wrangler"; fi
  if (( a2a_scratch_created )); then rm -rf "$A2A_DIR/.wrangler"; fi
  if (( desk_scratch_created )); then rm -rf "$DESK_DIR/.wrangler"; fi
  if (( page_scratch_created )); then rm -rf "$PAGE_DIR/.wrangler"; fi
  if (( sketch_scratch_created )); then rm -rf "$SKETCH_DIR/.wrangler"; fi
  if (( ${#made_package_json[@]} )); then rm -f "${made_package_json[@]}"; fi
  if [[ -n ${A2A_VARS:-} ]]; then rm -f "$A2A_VARS"; fi
  if [[ -n ${DESK_VARS:-} ]]; then rm -f "$DESK_VARS"; fi
  rm -rf "$STATE"
  exit "$status"
}
trap cleanup EXIT INT TERM
like_a_deploy

echo "== worker-build --profile wasm-release ($HUB_DIR, wasm target $WASM_TARGET_DIR)"
start=$(date +%s)
# CARGO_TERM_VERBOSE makes cargo name the hub package path for fresh builds too ("Fresh hub v0.1.0 (path)").
(cd "$HUB_DIR" && CARGO_TARGET_DIR=$WASM_TARGET_DIR CARGO_TERM_VERBOSE=true worker-build --profile wasm-release) >"$STATE/build.log" 2>&1 \
  || { tail -n 40 "$STATE/build.log" >&2; fail "worker-build --profile wasm-release"; }
echo "built in $(( $(date +%s) - start ))s"
# CI-002: the bundle must come from this tree: the build log names this worktree's crates/hub.
grep -qF "($HUB_DIR)" "$STATE/build.log" \
  || { tail -n 20 "$STATE/build.log" >&2; fail "worker-build log does not name $HUB_DIR (bundle not built from this tree)"; }

# MVP-000h: the wrangler [build] strip step runs a prebuilt cli binary by path, never cargo (cargo
# waits on the shared target lock). Build cli here, before wrangler starts, and give wrangler a
# per-run copy so a later build replacing debug/cli cannot change it mid-run.
echo "== cargo build -p cli (strip tool)"
(cd "$REPO" && cargo build -q -p cli) || fail "cargo build -p cli"
STRIP_BIN=$STATE/cli-strip
cp "$SHARED_TARGET_DIR/debug/cli" "$STRIP_BIN" || fail "copy $SHARED_TARGET_DIR/debug/cli"

echo "== d1 migrations (local)"
(cd "$HUB_DIR" && wrangler d1 migrations apply DB --local --persist-to "$STATE/persist") \
  >"$STATE/d1.log" 2>&1 \
  || { cat "$STATE/d1.log" >&2; fail "d1 migrations apply"; }

# M2-003a: a random per-run bootstrap secret (never a real one). The hub gets it as a --var and the
# test process as an env var, so tests/authz.rs can call POST /v1/auth/bootstrap.
BOOTSTRAP_OWNER_TOKEN=$(od -An -tx1 -N24 /dev/urandom | tr -d ' \n')
export BOOTSTRAP_OWNER_TOKEN
# M2-009: a random per-run attachment URL signing key (the hub fails closed without one).
ATTACHMENT_SIGNING_KEY=$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')
# M2-011a: a random P-256 VAPID key per run (never a real one). node generates it in memory; the
# private scalar and the uncompressed public point (base64url, space separated) go to the hub as
# --var, like the other per-run values.
VAPID_KEYS=$(node -e '
const { generateKeyPairSync } = require("crypto");
const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
const { d } = privateKey.export({ format: "jwk" });
const { x, y } = publicKey.export({ format: "jwk" });
const point = Buffer.concat([Buffer.from([4]), Buffer.from(x, "base64url"), Buffer.from(y, "base64url")]);
process.stdout.write(`${d} ${point.toString("base64url")}`);
')
VAPID_PRIVATE_KEY=${VAPID_KEYS% *}
VAPID_PUBLIC_KEY=${VAPID_KEYS#* }
[[ -n $VAPID_PRIVATE_KEY && -n $VAPID_PUBLIC_KEY ]] || fail "could not generate a VAPID key"
# M5-014b: a random per-run fleet task-token key (never a real one); the dev token route mints with it.
FLEET_TOKEN_KEY=$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')
# M2-002: a random per-run master key for org credentials (never a real one), base64 of 32 bytes.
MASTER_KEY=$(head -c 32 /dev/urandom | base64 | tr -d '\n')

# M2-010a: harmless test values for the app-link vars (a made-up team, bundle, package and
# fingerprint, not a real app), so tests/links.rs can check the configured documents live.
export APPLE_TEAM_ID=ABCDE12345 APPLE_BUNDLE_ID=dev.sprite.machine.test
export ANDROID_PACKAGE_NAME=dev.sprite.machine.test
ANDROID_SHA256_CERT_FINGERPRINTS=$(printf 'AB:%.0s' $(seq 1 31))AB
export ANDROID_SHA256_CERT_FINGERPRINTS

# The email sign-in: a made-up allowed address (never a real one). The hub gets it as a --var and
# the test process as an env var (tests/email_signin.rs). wrangler dev keeps the sign-in mail in a
# local file; with DEV_FIXTURES=1 the start answer also carries the link.
SIGNIN_EMAIL=signin-test@example.com
export SIGNIN_EMAIL

PORT=$(node -e 'const s=require("net").createServer().listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')
BASE="http://127.0.0.1:$PORT"

# TALK-003: the ideas test stands in for the reader of recordings, on a port and with a key of this run.
# --var goes to the hub only, so the A2A Worker reads its own from .dev.vars, which is removed on exit.
if [[ $name == ideas && $HUB_DEV_FIXTURES == 1 ]]; then
  [[ ! -e $A2A_DIR/.dev.vars ]] || fail "$A2A_DIR/.dev.vars is there already; move it away for this test"
  # The test opens this port minutes from now, so it is one the system doesn't hand out by itself:
  # below 32768. A port it does hand out can be taken by any connection in the meantime.
  TALKS_TEST_PORT=$(node -e 'const net=require("net");(function pick(){const port=20000+Math.floor(Math.random()*10000);const s=net.createServer().once("error",pick).listen(port,"127.0.0.1",()=>{console.log(port);s.close()})})()')
  TALKS_TEST_KEY=$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')
  export TALKS_TEST_PORT TALKS_TEST_KEY
  A2A_VARS=$A2A_DIR/.dev.vars
  printf 'TALKS_URL=http://127.0.0.1:%s\nTALKS_KEY=%s\nHUB_PUBLIC_URL=%s\n' "$TALKS_TEST_PORT" "$TALKS_TEST_KEY" "$BASE" >"$A2A_VARS"
fi
# APP-004: the apps test stands in for Cloudflare, on such a port, where its apps answer too. The desk
# Worker reads these from its own .dev.vars, which is removed on exit.
if [[ $name == apps && $HUB_DEV_FIXTURES == 1 ]]; then
  [[ ! -e $DESK_DIR/.dev.vars ]] || fail "$DESK_DIR/.dev.vars is there already; move it away for this test"
  CLOUD_TEST_PORT=$(node -e 'const net=require("net");(function pick(){const port=20000+Math.floor(Math.random()*10000);const s=net.createServer().once("error",pick).listen(port,"127.0.0.1",()=>{console.log(port);s.close()})})()')
  CLOUD_TEST_KEY=$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')
  export CLOUD_TEST_PORT CLOUD_TEST_KEY
  DESK_VARS=$DESK_DIR/.dev.vars
  printf 'APPS_CLOUDFLARE_ACCOUNT_ID=acc1\nAPPS_CLOUDFLARE_API_TOKEN=%s\nAPPS_CLOUDFLARE_API=http://127.0.0.1:%s/api\nAPPS_ADDRESS=http://127.0.0.1:%s/at/{subdomain}/{name}\n' \
    "$CLOUD_TEST_KEY" "$CLOUD_TEST_PORT" "$CLOUD_TEST_PORT" >"$DESK_VARS"
fi
# M5C-002: wrangler is started by a function so the restart watcher below can start it again on
# the same port and persist dir. The current pid is kept in $STATE/wrangler.pid. One session runs
# the five Workers: the hub (first config, on $PORT), sm-hub-flows (the Flow DO the hub binds by
# script_name, crates/flows-worker), sm-hub-a2a (the A2A routes the hub forwards to,
# crates/a2a-worker, M2-004a) laelaps-desk (crates/desk-worker, APP-003)
# and laelaps-page (crates/page-worker, IDEA-044); the --var bindings go to the hub.
start_wrangler() {
  (cd "$HUB_DIR" && exec env HUB_WASM_TARGET_DIR="$WASM_TARGET_DIR" HUB_STRIP_BIN="$STRIP_BIN" setsid wrangler dev \
    -c wrangler.toml -c ../flows-worker/wrangler.toml -c ../a2a-worker/wrangler.toml -c ../desk-worker/wrangler.toml -c ../page-worker/wrangler.toml --local --test-scheduled --inspector-port 0 --ip 127.0.0.1 --port "$PORT" \
    --persist-to "$STATE/persist" --var "BOOTSTRAP_OWNER_TOKEN:$BOOTSTRAP_OWNER_TOKEN" \
    --var "ATTACHMENT_SIGNING_KEY:$ATTACHMENT_SIGNING_KEY" --var "MASTER_KEY:$MASTER_KEY" \
    --var "FLEET_TOKEN_KEY:$FLEET_TOKEN_KEY" "${dev_fixtures_args[@]}" \
    --var "VAPID_PRIVATE_KEY:$VAPID_PRIVATE_KEY" --var "VAPID_PUBLIC_KEY:$VAPID_PUBLIC_KEY" \
    --var "APPLE_TEAM_ID:$APPLE_TEAM_ID" --var "APPLE_BUNDLE_ID:$APPLE_BUNDLE_ID" \
    --var "ANDROID_PACKAGE_NAME:$ANDROID_PACKAGE_NAME" \
    --var "ANDROID_SHA256_CERT_FINGERPRINTS:$ANDROID_SHA256_CERT_FINGERPRINTS" \
    --var "SIGNIN_EMAIL:$SIGNIN_EMAIL" \
    --show-interactive-dev-session=false) >>"$LOG" 2>&1 </dev/null &
  echo $! >"$STATE/wrangler.pid"
}

# Ready = /healthz answers 200 (wrangler dev reruns the [build] command, warm, a few seconds).
wait_ready() {
  local pid i code
  pid=$(cat "$STATE/wrangler.pid")
  for i in $(seq 1 240); do
    kill -0 "$pid" 2>/dev/null || return 2
    code=$(curl -s --max-time 2 -o /dev/null -w '%{http_code}' "$BASE/healthz" || true)
    if [[ $code == 200 ]]; then
      echo "ready after ~${i}s"
      return 0
    fi
    sleep 1
  done
  return 1
}

echo "== wrangler dev --local --test-scheduled on port $PORT"
start_wrangler
WRANGLER_PID=$(cat "$STATE/wrangler.pid")
wait_ready || case $? in
  2) fail "wrangler dev exited early" ;;
  *) fail "wrangler dev not ready after 240s (GET /healthz != 200)" ;;
esac

# IDEA-026: the sketch Worker, for the ideas test. It has an address of its own, so it is a session of
# its own; wrangler connects its A2A binding to the A2A Worker of the session above.
if [[ ( $name == ideas || $name == apps ) && $HUB_DEV_FIXTURES == 1 ]]; then
  SKETCH_PORT=$(node -e 'const s=require("net").createServer().listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})')
  export SKETCH_TEST_URL=http://127.0.0.1:$SKETCH_PORT
  echo "== wrangler dev (the ${SKETCH_DIR##*/}) on port $SKETCH_PORT"
  (cd "$SKETCH_DIR" && exec env HUB_WASM_TARGET_DIR="$WASM_TARGET_DIR" HUB_STRIP_BIN="$STRIP_BIN" setsid wrangler dev \
    -c wrangler.toml --local --inspector-port 0 --ip 127.0.0.1 --port "$SKETCH_PORT" --persist-to "$STATE/sketch" \
    --var DEV_FIXTURES:1 --show-interactive-dev-session=false) >"$STATE/sketch.log" 2>&1 </dev/null &
  SKETCH_PID=$!
  # Ready = it answers a link that opens nothing, which it asks the A2A Worker about.
  for i in $(seq 1 240); do
    kill -0 "$SKETCH_PID" 2>/dev/null || fail "the ${SKETCH_DIR##*/} exited early"
    code=$(curl -s --max-time 2 -o /dev/null -w '%{http_code}' "$SKETCH_TEST_URL/00000000000000000000000000000000" || true)
    [[ $code == 404 ]] && break
    sleep 1
  done
  [[ $code == 404 ]] || fail "the ${SKETCH_DIR##*/} is not ready after 240s (it answered $code)"
fi

# M5C-002: a test that writes $HUB_RESTART_REQUEST gets wrangler stopped and started again (same
# port, same persisted state); $HUB_RESTART_DONE appears when /healthz answers again, holding
# "ok" or "fail".
HUB_RESTART_REQUEST=$STATE/restart.request
HUB_RESTART_DONE=$STATE/restart.done
export HUB_RESTART_REQUEST HUB_RESTART_DONE
(
  while true; do
    if [[ -e $HUB_RESTART_REQUEST ]]; then
      rm -f "$HUB_RESTART_REQUEST" "$HUB_RESTART_DONE"
      echo "== restart wrangler (requested by the test)" >>"$LOG"
      stop_wrangler "$(cat "$STATE/wrangler.pid")"
      for _ in $(seq 1 50); do
        curl -s --max-time 1 -o /dev/null "$BASE/healthz" || break
        sleep 0.2
      done
      start_wrangler
      if wait_ready >>"$LOG" 2>&1; then echo ok >"$HUB_RESTART_DONE"; else echo fail >"$HUB_RESTART_DONE"; fi
    fi
    sleep 0.3
  done
) &
RESTART_WATCHER=$!

echo "== cargo test -p hub --features live --test $name (HUB_URL=$BASE, DEV_FIXTURES=$HUB_DEV_FIXTURES)"
# HUB_DIR and HUB_PERSIST let a test read the local state itself (tests/org_settings.rs scans
# the local D1 files for plaintext).
(cd "$REPO" && HUB_URL="$BASE" HUB_DEV_FIXTURES="$HUB_DEV_FIXTURES" HUB_DIR="$HUB_DIR" \
  HUB_PERSIST="$STATE/persist" cargo test -p hub --features live --test "$name" -- --nocapture)
# APP-004: the key of the apps' account is in nothing that the Workers logged.
if [[ -n ${CLOUD_TEST_KEY:-} ]] && grep -qF "$CLOUD_TEST_KEY" "$LOG" "$STATE/sketch.log"; then
  fail "a log has the key of the apps' account in it"
fi
echo "PASS hub-test $name"
