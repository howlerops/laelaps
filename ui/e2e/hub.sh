#!/usr/bin/env bash
# Start the hub for the app's tests (ui/e2e/run.sh), like scripts/hub-test.sh: apply the local D1
# migrations into a throwaway state dir, then `wrangler dev --local` on $SM_PORT with random
# per-run secrets (BOOTSTRAP_OWNER_TOKEN, ATTACHMENT_SIGNING_KEY and the made-up SIGNIN_EMAIL from
# the environment, set by run.sh) and DEV_FIXTURES=1 (so the email sign-in's start answer carries
# the link; wrangler dev keeps the mail itself in a local file). Runs until it gets SIGTERM; then wrangler's whole
# process group (workerd included) is killed and the state dir removed.
#
# Moved from web/tests/helpers-hub.sh when web/ was retired (M7-009b8).
#
# Local only. Never runs `wrangler deploy`, `wrangler login` or anything `--remote`.
set -euo pipefail

: "${SM_PORT:?}" "${BOOTSTRAP_OWNER_TOKEN:?}" "${ATTACHMENT_SIGNING_KEY:?}" "${SIGNIN_EMAIL:?}"

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
HUB_DIR=$REPO/crates/hub
# The A2A Worker (crates/a2a-worker) and the desk Worker (crates/desk-worker: the UI profile, the apps)
# run in the same session.
A2A_DIR=$REPO/crates/a2a-worker
DESK_DIR=$REPO/crates/desk-worker
# And the page Worker (crates/page-worker), where several people write on an idea at once.
PAGE_DIR=$REPO/crates/page-worker

# CI-002: the wasm32 build goes to a target dir keyed by this worktree's root, like
# scripts/hub-test.sh, so another worktree's build never replaces the hub this run serves.
WASM_TARGET_DIR=${CARGO_TARGET_DIR:-$REPO/target}/wasm-$(printf '%s' "$REPO" | sha256sum | cut -c1-16)

# RUSTFLAGS (lld) is for the native target only; `strip` breaks worker-build 0.8.7.
unset RUSTFLAGS RUSTC_WRAPPER
export CARGO_PROFILE_RELEASE_STRIP=false
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}"
export WRANGLER_SEND_METRICS=false

# WEB-004: a random per-run P-256 VAPID key (never a real one), so the hub can sign pushes to the
# test's fake push service; as scripts/hub-test.sh does.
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

STATE=$(mktemp -d)
WRANGLER_PID=""
scratch_created=0
[[ -e $HUB_DIR/.wrangler ]] || scratch_created=1
a2a_scratch_created=0
[[ -e $A2A_DIR/.wrangler ]] || a2a_scratch_created=1
desk_scratch_created=0
[[ -e $DESK_DIR/.wrangler ]] || desk_scratch_created=1
page_scratch_created=0
[[ -e $PAGE_DIR/.wrangler ]] || page_scratch_created=1

cleanup() {
  trap - EXIT INT TERM
  if [[ -n $WRANGLER_PID ]]; then
    kill -TERM -- "-$WRANGLER_PID" 2>/dev/null || true
    for _ in 1 2 3 4 5 6 7 8 9 10; do
      kill -0 "$WRANGLER_PID" 2>/dev/null || break
      sleep 0.5
    done
    kill -KILL -- "-$WRANGLER_PID" 2>/dev/null || true
    wait "$WRANGLER_PID" 2>/dev/null || true
  fi
  if (( scratch_created )); then rm -rf "$HUB_DIR/.wrangler"; fi
  if (( a2a_scratch_created )); then rm -rf "$A2A_DIR/.wrangler"; fi
  if (( desk_scratch_created )); then rm -rf "$DESK_DIR/.wrangler"; fi
  if (( page_scratch_created )); then rm -rf "$PAGE_DIR/.wrangler"; fi
  rm -rf "$STATE"
}
trap 'cleanup; exit 0' TERM INT
trap cleanup EXIT

(cd "$HUB_DIR" && wrangler d1 migrations apply DB --local --persist-to "$STATE/persist") \
  >"$STATE/d1.log" 2>&1 || { cat "$STATE/d1.log" >&2; echo "FAIL: d1 migrations apply" >&2; exit 1; }

# MVP-000h: the wrangler [build] strip step runs a prebuilt cli binary by path, never cargo. Build
# cli before wrangler starts and give wrangler a per-run copy (as scripts/hub-test.sh does).
(cd "$REPO" && cargo build -q -p cli) || { echo "FAIL: cargo build -p cli" >&2; exit 1; }
STRIP_BIN=$STATE/cli-strip
cp "${CARGO_TARGET_DIR:-$REPO/target}/debug/cli" "$STRIP_BIN" || { echo "FAIL: copy the cli binary" >&2; exit 1; }

(cd "$HUB_DIR" && exec env HUB_WASM_TARGET_DIR="$WASM_TARGET_DIR" HUB_STRIP_BIN="$STRIP_BIN" setsid wrangler dev -c wrangler.toml -c ../a2a-worker/wrangler.toml -c ../desk-worker/wrangler.toml -c ../page-worker/wrangler.toml --local --ip 127.0.0.1 --port "$SM_PORT" \
  --persist-to "$STATE/persist" \
  --var "BOOTSTRAP_OWNER_TOKEN:$BOOTSTRAP_OWNER_TOKEN" \
  --var "ATTACHMENT_SIGNING_KEY:$ATTACHMENT_SIGNING_KEY" \
  --var "FLEET_TOKEN_KEY:$(od -An -tx1 -N32 /dev/urandom | tr -d ' \n')" \
  --var "DEV_FIXTURES:1" \
  --var "SIGNIN_EMAIL:$SIGNIN_EMAIL" \
  --var "VAPID_PRIVATE_KEY:$VAPID_PRIVATE_KEY" --var "VAPID_PUBLIC_KEY:$VAPID_PUBLIC_KEY" \
  --show-interactive-dev-session=false) &
WRANGLER_PID=$!
wait "$WRANGLER_PID"
