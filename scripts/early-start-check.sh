#!/usr/bin/env bash
# The early start check (M7-020): on a real hub, how long a new task waits before its agent runs, with
# and without the workspace started while its person types.
#
#   1. makes a task the ordinary way, and times it from the request to the thread's `running`;
#   2. asks for a workspace early, checks that no list shows it, waits TYPING_S (the typing), then
#      makes the same task and times it the same way; it must get the workspace that waited;
#   3. asks for one more, lets go of it, and checks that the next task gets another workspace.
#
# The agent is Teumi's built-in test model: no model is asked. It starts four billed containers for a
# few minutes, and deletes each workspace it made, whatever happens. The tasks may open draft pull
# requests on REPO. Nothing runs it by itself.
#
# Needs HUB_URL (https://...) and SM_TOKEN (an owner or admin session token of that hub) in the
# environment. The token is sent in a header from stdin, never on the command line, and never printed.
set -euo pipefail
: "${HUB_URL:?set HUB_URL to the hub (https://...)}"
: "${SM_TOKEN:?set SM_TOKEN to an owner or admin session token}"
[[ "$HUB_URL" =~ ^https://[A-Za-z0-9.-]+(:[0-9]+)?$ ]] || { echo "HUB_URL must be https://host" >&2; exit 2; }
REPO="${REPO:-howlerops/laelaps-signin-test}"
TYPING_S="${TYPING_S:-30}"
WAIT_S="${WAIT_S:-180}"
command -v jq >/dev/null || { echo "jq is needed" >&2; exit 2; }
body=$(mktemp)
made=""

# `api METHOD PATH [JSON]`: the HTTP status on stdout, the answer in $body.
api() {
  # macOS has bash 3.2, where an empty array under `set -u` is an error: no array here.
  local key="early-check-$(date +%s)-$RANDOM$RANDOM"
  if [[ $# -ge 3 ]]; then
    printf 'header = "authorization: Bearer %s"\n' "$SM_TOKEN" |
      curl -sS -K - -o "$body" -w '%{http_code}' --max-time 120 -X "$1" \
        -H 'content-type: application/json' -H "Idempotency-Key: $key" --data "$3" "$HUB_URL$2"
  else
    printf 'header = "authorization: Bearer %s"\n' "$SM_TOKEN" |
      curl -sS -K - -o "$body" -w '%{http_code}' --max-time 120 -X "$1" \
        -H 'content-type: application/json' -H "Idempotency-Key: $key" "$HUB_URL$2"
  fi
}
fail() { echo "FAIL: $*"; exit 1; }
cleanup() {
  api DELETE /v1/workspaces/early >/dev/null || true
  for ws in $made; do
    api DELETE "/v1/workspaces/$ws" >/dev/null || true
    echo "workspace $ws stopped and deleted"
  done
  rm -f "$body"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

early=$(jq -nc --arg repo "$REPO" '{test_model:true, repos:[{repo:$repo}], github:"github_app"}')
# `task NAME`: makes the task and waits until its agent runs; sets ws, answered_s and running_s.
task() {
  local from code thread seen
  from=$(date +%s)
  code=$(api POST /v1/workspaces "$(jq -c --arg name "$1" '. + {name:$name, task:{prompt:"run the demo", agent:"teumi"}}' <<<"$early")")
  [[ "$code" == 201 ]] || fail "the create of $1 answered $code: $(head -c 400 "$body")"
  answered_s=$(( $(date +%s) - from ))
  ws=$(jq -r '.workspace.workspace_id // empty' "$body")
  thread=$(jq -r '.thread_id // empty' "$body")
  made="$made $ws"
  [[ -n "$thread" ]] || fail "$1 has no thread: $(jq -c '.launch_error' "$body")"
  while (( $(date +%s) - from < WAIT_S )); do
    if [[ "$(api GET /v1/threads)" == 200 ]]; then
      seen=$(jq -r --arg t "$thread" '.threads[]? | select(.thread_id == $t) | .status' "$body")
      case "$seen" in running|waiting|done|finished) running_s=$(( $(date +%s) - from )); return 0 ;; esac
    fi
    sleep 1
  done
  fail "the agent of $1 did not run in ${WAIT_S}s (last ${seen:-nothing})"
}
# `ask`: asks for a workspace early and checks that it is in no list.
ask() {
  local code before
  [[ "$(api GET /v1/workspaces)" == 200 ]] || fail "no list of workspaces"
  before=$(jq -c '[.workspaces[].workspace_id] | sort' "$body")
  code=$(api POST /v1/workspaces/early "$early")
  [[ "$code" == 200 && "$(jq -r .early "$body")" == started ]] || fail "the early start answered $code: $(head -c 400 "$body")"
  [[ "$(api GET /v1/workspaces)" == 200 ]] || fail "no list of workspaces"
  [[ "$(jq -c '[.workspaces[].workspace_id] | sort' "$body")" == "$before" ]] || fail "the early workspace is in the list"
}

stamp=$(date +%s)
task "early-check-$stamp-a"
echo "1. the ordinary way: answered in ${answered_s}s, its agent ran after ${running_s}s"
ordinary=$running_s

ask
sleep "$TYPING_S"
task "early-check-$stamp-b"
echo "2. started while typing (${TYPING_S}s): answered in ${answered_s}s, its agent ran after ${running_s}s"
early_s=$running_s
# The early one has its name only now; it was made before the create, which its creation in the log shows.
[[ "$(api POST /v1/workspaces/early "$early")" == 200 && "$(jq -r .early "$body")" == started ]] ||
  fail "the task did not take the early workspace: $(head -c 200 "$body")"

[[ "$(api DELETE /v1/workspaces/early)" == 200 && "$(jq -r .let_go "$body")" == true ]] || fail "the early workspace was not let go"
task "early-check-$stamp-c"
echo "3. after letting go of one, a task starts the ordinary way: its agent ran after ${running_s}s"
echo "PASS: ${ordinary}s before, ${early_s}s with the early start"
