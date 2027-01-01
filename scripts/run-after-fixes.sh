#!/usr/bin/env bash
# Jan 1, after PRs 236 to 239 are live: the checks, in order, in one Mac session (bash 3.2 is fine).
#   1. wake-message-check.sh: the full test-model run (start, draft PR, sleep, a message wakes it,
#      delete). It is also the first task on the new image, which starts the ordinary way.
#   2. early-start-check.sh: how long a task waits before its agent runs, the ordinary way and with
#      the workspace started while its person types (M7-020), and that a let-go start is not used.
#   3. One early start asked for and never used: this script asks once and leaves it. The hub
#      should let it go and delete it about five minutes later (read from the hub's records).
# Teumi's test model only: no model is asked. Each check deletes its own workspaces.
#
# Run from the laelaps clone, inside bash, with HUB_URL and SM_TOKEN already set in this shell (as
# for the earlier runs). The token is never printed or put on a command line.
set -euo pipefail
: "${HUB_URL:?set HUB_URL first}"
: "${SM_TOKEN:?set SM_TOKEN first}"
command -v jq >/dev/null || { echo "jq is needed" >&2; exit 2; }
git fetch -q origin main
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
git show origin/main:scripts/wake-message-check.sh >"$dir/wake-message-check.sh"
git show origin/main:scripts/early-start-check.sh >"$dir/early-start-check.sh"

gone() {
  local code
  code=$(printf 'header = "authorization: Bearer %s"\n' "$SM_TOKEN" |
    curl -sS -K - -o "$dir/ws.json" -w '%{http_code}' --max-time 60 "$HUB_URL/v1/workspaces/$1") || return 1
  [[ "$code" == 404 ]] && return 0
  [[ "$code" == 200 ]] && [[ "$(jq -r .status "$dir/ws.json")" == archived ]]
}

run() {
  local name=$1 log="$dir/$1.log" ws status
  echo "=== $name $(date -u +%H:%M:%SZ)"
  set +e
  bash "$dir/$name" 2>&1 | tee "$log"
  status=${PIPESTATUS[0]}
  set -e
  for ws in $(grep -o 'workspace ws_[0-9a-f]\{32\} stopped and deleted' "$log" | cut -d' ' -f2 || true); do
    if ! gone "$ws"; then
      echo "STOPPED: $name could not delete its workspace $ws; delete it on the page, then run the rest by hand"
      exit 1
    fi
  done
  if [[ $status -ne 0 ]]; then
    echo "STOPPED: $name failed (exit $status); the checks after it were not run"
    exit 1
  fi
}

run wake-message-check.sh
run early-start-check.sh

echo "=== one unused early start $(date -u +%H:%M:%SZ)"
early=$(jq -nc '{test_model:true, repos:[{repo:"howlerops/laelaps-signin-test"}], github:"github_app"}')
code=$(printf 'header = "authorization: Bearer %s"\n' "$SM_TOKEN" |
  curl -sS -K - -o "$dir/early.json" -w '%{http_code}' --max-time 120 -X POST \
    -H 'content-type: application/json' -H "Idempotency-Key: early-unused-$(date +%s)-$RANDOM" \
    --data "$early" "$HUB_URL/v1/workspaces/early")
echo "asked at $(date -u +%H:%M:%SZ): $code $(jq -c '{early}' "$dir/early.json" 2>/dev/null || true)"
echo "ALL DONE: leave it; the hub lets it go about five minutes after this line"
