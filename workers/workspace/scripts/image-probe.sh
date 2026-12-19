#!/usr/bin/env bash
# The image-reference probe (sandbox-spike.yml, spike `image-probe`): checks on the deployed
# preview Worker which images a start accepts (src/sandbox.ts `resolveImage`) and that a container
# that fails to start fails the start. Four short idle (`sleep infinity`) starts on `lite`:
#
# 1. a hub tag (`2026.12.18-probe`)             -> 400 invalid_argument, nothing started;
# 2. `DIGEST`, a registered image's digest       -> 200, exec answers, stop (the image CI pushed to
#                                                   sm-workspace, started by the preview's DO);
# 3. a digest that is not in the registry        -> an error (it used to answer 200), stopped after;
# 4. `workspace` (wrangler's image map)          -> 200, exec answers, stop.
#
# Prints one JSON object. Needs SM_SPIKE_URL, SM_SPIKE_TOKEN and DIGEST (sha256:<64 hex>).
set -euo pipefail

[[ "${DIGEST:-}" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "DIGEST must be sha256:<64 hex>" >&2; exit 1; }
: "${SM_SPIKE_URL:?}" "${SM_SPIKE_TOKEN:?}"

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
  rpc start "{\"image\":\"$1\",\"instance\":\"lite\",\"mode\":\"idle\"}"
}

results=()
fail=0
check() { # name status-line expected-status
  local code=${2% *} secs=${2#* }
  local err
  err=$(jq -c '.error // null' "$body" 2>/dev/null || echo null)
  results+=("{\"case\":\"$1\",\"status\":$code,\"seconds\":$secs,\"error\":$err}")
  if [[ "$3" == "!200" ]]; then [[ "$code" != 200 ]] || fail=1; else [[ "$code" == "$3" ]] || fail=1; fi
}

check tag "$(start 2026.12.18-probe)" 400
check digest "$(start "$DIGEST")" 200
check digest_exec "$(rpc exec '{"cmd":["uname","-a"]}')" 200
check digest_stop "$(rpc stop '{}')" 200
check missing_digest "$(start "sha256:$(printf '0%.0s' {1..64})")" '!200'
check missing_status "$(rpc status '{}')" 200
[[ "$(jq -r '.value.state // .state // empty' "$body")" == stopped ]] || fail=1
rpc stop '{}' >/dev/null
check name "$(start workspace)" 200
check name_exec "$(rpc exec '{"cmd":["uname","-a"]}')" 200
check name_stop "$(rpc stop '{}')" 200

printf '{"spike":"image-probe","ok":%s,"cases":[%s]}\n' \
  "$([[ $fail == 0 ]] && echo true || echo false)" "$(IFS=,; echo "${results[*]}")"
exit "$fail"
