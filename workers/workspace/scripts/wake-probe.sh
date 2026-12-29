#!/usr/bin/env bash
# The wake probe (sandbox-spike.yml, spike `wake-probe`): on the deployed preview Worker, starts
# one idle workspace on DIGEST that sleeps after 5 s idle, writes what a task leaves behind (a
# git repo with a commit in /workspace, files in the agents' folders), waits for it to sleep
# (every SLEEP_DIRS backup, then stop), wakes it in `runner` mode the way the hub does (the
# runner waits for the wake marker; its hub is a port nothing listens on, so it keeps trying: the
# real hub turns the made-up credential away and the runner then exits, and the container with it,
# sometimes before the read below, as on Dec 29), and checks the files came back. Prints one JSON object with each step's answer and the workspace's sleep log.
# Needs SM_SPIKE_URL, SM_SPIKE_TOKEN and DIGEST (sha256:<64 hex>).
set -euo pipefail

[[ "${DIGEST:-}" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "DIGEST must be sha256:<64 hex>" >&2; exit 1; }
: "${SM_SPIKE_URL:?}" "${SM_SPIKE_TOKEN:?}"
INSTANCE="${INSTANCE:-standard-2}"
MODE="${WAKE_MODE:-runner}"

# Named as the hub names workspaces (`org:workspace`), so the full copy below may name it in forkFrom.
ws="probe:sm-wake-$(openssl rand -hex 4)"
fork="probe:sm-fork-$(openssl rand -hex 4)"
body=$(mktemp)
trap 'rm -f "$body"' EXIT

# Cloudflare's own edge can answer a request to a just-deployed preview Worker with a bare
# "error code: 10xx" (1042, 1104 seen on Dec 28) before the Worker runs at all: try such a call
# again, up to 3 times, 2 s apart. Any answer from the Worker itself counts as it is.
rpc_once() {
  printf 'header = "authorization: Bearer %s"\n' "$SM_SPIKE_TOKEN" |
    curl -sS -K - -o "$body" -w '%{http_code}' --max-time 300 -X POST \
      -H 'content-type: application/json' --data "$2" "$SM_SPIKE_URL/w/${3:-$ws}/rpc/$1"
}
rpc() {
  local code
  for _ in 1 2 3; do
    code=$(rpc_once "$@")
    grep -Eq '^error code: 1[0-9]{3}' "$body" || break
    sleep 2
  done
  printf '%s' "$code"
}
answer() { jq -c '.error // .value // .' "$body" 2>/dev/null || head -c 2000 "$body" | jq -Rs .; }

# The preview Worker can answer before its route is up everywhere: wait for five 200s in a row.
ok=0
for _ in $(seq 1 90); do
  if [[ "$(rpc status '{}')" == 200 ]]; then ok=$((ok + 1)); else ok=0; fi
  [[ $ok -ge 5 ]] && break
  sleep 1
done

steps=()
step() { steps+=("$(jq -nc --arg name "$1" --arg code "$2" --argjson body "$3" '{step:$name,status:($code|tonumber),answer:$body}')"); }
sh_exec() { jq -nc --arg s "$1" '{cmd:["sh","-c",$s],env:{}}'; }

start=$(jq -nc --arg image "$DIGEST" --arg inst "$INSTANCE" '{image:$image,instance:$inst,mode:"idle",sleepAfterMs:5000}')
code=$(rpc start "$start"); step start "$code" "$(answer)"
if [[ "$code" == 200 ]]; then
  code=$(rpc exec "$(sh_exec 'set -e; mkdir -p /workspace/repo && cd /workspace/repo && git init -q && git config user.email p@p && git config user.name p && echo hello > README.md && git add README.md && git commit -qm one && mkdir -p /home/harness/.teumi /home/harness/.claude && echo kept > /home/harness/.teumi/probe.txt && chown -R harness: /workspace /home/harness 2>/dev/null || true; echo written')")
  step write "$code" "$(answer)"
  asleep=false
  for _ in $(seq 1 60); do
    code=$(rpc status '{}')
    if [[ "$code" == 200 ]] && [[ "$(jq -r '.value.asleep // false' "$body")" == true ]]; then asleep=true; break; fi
    sleep 5
  done
  step asleep "$code" "$(answer)"
  if [[ "$asleep" == true ]]; then
    # M4-013a: a full copy of the asleep workspace, from its own sleep backups, before the wake.
    # In idle mode: the copy needs no runner, only its files.
    copy=$(jq -nc --arg image "$DIGEST" --arg inst "$INSTANCE" --arg from "$ws" '{image:$image,instance:$inst,mode:"idle",forkFrom:$from}')
    code=$(rpc start "$copy" "$fork"); step fork_start "$code" "$(answer)"
    if [[ "$code" == 200 ]]; then
      code=$(rpc exec "$(sh_exec 'cat /workspace/repo/README.md; cd /workspace/repo && git log --oneline | head -1')" "$fork")
      step fork_files "$code" "$(answer)"
    fi
    rpc stop '{}' "$fork" >/dev/null || true
    if [[ "$MODE" == runner ]]; then
      wake=$(jq -nc '{mode:"runner",env:{SM_HUB_URL:"http://127.0.0.1:9",SM_MACHINE_ID:"mch_ws_probe",SM_MACHINE_CREDENTIAL:"probe-not-a-credential"}}')
    else
      wake='{"mode":"idle"}'
    fi
    t0=$(date +%s)
    code=$(rpc wake "$wake"); step wake "$code" "$(answer)"
    step wake_seconds 200 "$(( $(date +%s) - t0 ))"
    code=$(rpc exec "$(sh_exec 'cat /workspace/repo/README.md /home/harness/.teumi/probe.txt; cd /workspace/repo && git log --oneline | head -1')")
    step files_back "$code" "$(answer)"
  fi
  code=$(rpc status '{}'); step status "$code" "$(answer)"
  rpc stop '{}' >/dev/null || true
fi
printf '{"workspace":"%s","mode":"%s","steps":[%s]}\n' "$ws" "$MODE" "$(IFS=,; echo "${steps[*]}")"
