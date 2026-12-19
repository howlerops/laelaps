#!/usr/bin/env bash
# The image-reference probe (sandbox-spike.yml, spike `image-probe`): checks on the deployed
# preview Worker which images a start accepts (src/sandbox.ts `resolveImage`) and that a container
# that fails to start fails the start. Short idle (`sleep infinity`) starts on INSTANCE:
#
# - a hub tag (`2026.12.18-probe`)        -> 400 invalid_argument, nothing started;
# - `DIGEST` (an image pushed to the account's sm-workspace repository, as the hub sends a
#   registered version), and the same as a full registry.cloudflare.com reference: recorded;
# - `workspace-registered`, the same image as a named image in the preview's image map (the
#   workflow adds it): recorded;
# - a digest that is not in the registry  -> an error (it used to answer 200), stopped after;
# - `workspace` (wrangler's image map)    -> 200, exec answers, stop.
#
# Prints one JSON object. Needs SM_SPIKE_URL, SM_SPIKE_TOKEN, DIGEST (sha256:<64 hex>) and
# CLOUDFLARE_ACCOUNT_ID; INSTANCE defaults to standard-2 (the image needs a 4 GB disk).
set -euo pipefail

[[ "${DIGEST:-}" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "DIGEST must be sha256:<64 hex>" >&2; exit 1; }
: "${SM_SPIKE_URL:?}" "${SM_SPIKE_TOKEN:?}" "${CLOUDFLARE_ACCOUNT_ID:?}"
INSTANCE="${INSTANCE:-standard-2}"

ws="sm-probe-$(openssl rand -hex 4)"
body=$(mktemp)
trap 'rm -f "$body"' EXIT

# rpc <method> <json> -> prints "<status> <seconds>", the body in $body. The token goes on stdin.
rpc() {
  printf 'header = "authorization: Bearer %s"\n' "$SM_SPIKE_TOKEN" |
    curl -sS -K - -o "$body" -w '%{http_code} %{time_total}' -X POST \
      -H 'content-type: application/json' --data "$2" "$SM_SPIKE_URL/w/$ws/rpc/$1"
}

start() {
  rpc start "{\"image\":\"$1\",\"instance\":\"$INSTANCE\",\"mode\":\"idle\"}"
}

results=()
fail=0
record() { # name status-line expected-status ("any", "!200" or a status)
  local code=${2% *} secs=${2#* }
  local err
  err=$(jq -c '.error // null' "$body" 2>/dev/null || echo null)
  results+=("{\"case\":\"$1\",\"status\":$code,\"seconds\":$secs,\"error\":$err}")
  case "$3" in
    any) ;;
    '!200') [[ "$code" != 200 ]] || fail=1 ;;
    *) [[ "$code" == "$3" ]] || fail=1 ;;
  esac
  [[ "$code" == 200 ]]
}

# start <name> <image> <expected>: start, and when it answered 200, exec and stop.
probe() {
  if record "$1" "$(start "$2")" "$3"; then
    record "$1_exec" "$(rpc exec '{"cmd":["uname","-a"]}')" 200 || true
  fi
  record "$1_stop" "$(rpc stop '{}')" 200 || true
}

record tag "$(start 2026.12.18-probe)" 400 || true
probe digest "$DIGEST" any
probe full_ref "registry.cloudflare.com/$CLOUDFLARE_ACCOUNT_ID/sm-workspace@$DIGEST" any
probe registered_name workspace-registered any
record missing_digest "$(start "sha256:$(printf '0%.0s' {1..64})")" '!200' || true
record missing_status "$(rpc status '{}')" 200 || true
[[ "$(jq -r '.value.state // empty' "$body")" == stopped ]] || fail=1
rpc stop '{}' >/dev/null
probe name workspace 200

printf '{"spike":"image-probe","instance":"%s","ok":%s,"cases":[%s]}\n' "$INSTANCE" \
  "$([[ $fail == 0 ]] && echo true || echo false)" "$(IFS=,; echo "${results[*]}")"
exit "$fail"
