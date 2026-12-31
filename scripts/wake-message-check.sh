#!/usr/bin/env bash
# The wake message check (Dec 27 live run): on a real hub, a cloud task's second message, sent
# while its workspace sleeps, must wake the workspace and run to its end.
#
#   1. makes a workspace on Teumi's built-in test model (no model is asked) with a task, and
#      waits for that task to end;
#   2. waits for the workspace to sleep (its machine leaves `online`);
#   3. sends a second message to the task's thread, checks that the hub took it within
#      ANSWER_MAX_S seconds (default 5) without waiting for the wake, and waits for the hub to
#      say the task ran again (the thread is `running` and then `done` after the message);
#   4. stops and deletes the workspace, and leaves the thread, so its events and the audit log's
#      wake trace (`machine.*`, `task.*`, PR 172) can still be read.
#
# It starts a billed container twice (the start and the wake), for about SLEEP_AFTER_S plus a
# few minutes. The first task may open a draft pull request on REPO. Nothing runs it by itself.
#
# Needs HUB_URL (https://...) and SM_TOKEN (an owner or admin session token of that hub) in the
# environment. The token is sent in a header from stdin, never on the command line, and never
# printed. REPO (default howlerops/laelaps-signin-test) must be reachable by the hub's GitHub App.
# Prints one line per step and PASS or FAIL; exits non-zero on FAIL.
set -euo pipefail
: "${HUB_URL:?set HUB_URL to the hub (https://...)}"
: "${SM_TOKEN:?set SM_TOKEN to an owner or admin session token}"
[[ "$HUB_URL" =~ ^https://[A-Za-z0-9.-]+(:[0-9]+)?$ ]] || { echo "HUB_URL must be https://host" >&2; exit 2; }
REPO="${REPO:-howlerops/laelaps-signin-test}"
SLEEP_AFTER_S="${SLEEP_AFTER_S:-60}"
WAIT_S="${WAIT_S:-600}"
# Most seconds the second message may take to be answered while its workspace sleeps.
ANSWER_MAX_S="${ANSWER_MAX_S:-5}"
[[ "$ANSWER_MAX_S" =~ ^[0-9]+$ ]] || { echo "ANSWER_MAX_S must be a whole number of seconds" >&2; exit 2; }
command -v jq >/dev/null || { echo "jq is needed" >&2; exit 2; }
body=$(mktemp)
trap 'rm -f "$body"' EXIT

# `api METHOD PATH [JSON]`: the HTTP status on stdout, the answer in $body.
api() {
  # macOS has bash 3.2, where an empty array under `set -u` is an error: no array here.
  local key="wake-check-$(date +%s)-$RANDOM$RANDOM"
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
now() { date -u +%Y-%m-%dT%H:%M:%SZ; }
row() { jq -c --arg t "$1" '.threads[]? | select(.thread_id == $t) | {status, updated_at}' "$body"; }

# `wait_status THREAD STATUS AFTER`: the thread's row reads STATUS, updated at or after AFTER.
wait_status() {
  local deadline=$(( $(date +%s) + WAIT_S )) seen=""
  while (( $(date +%s) < deadline )); do
    if [[ "$(api GET "/v1/threads?machine_id=$machine")" == 200 ]]; then
      seen=$(row "$1")
      if [[ -n "$seen" ]] && [[ "$(jq -r .status <<<"$seen")" == "$2" ]] &&
        [[ ! "$(jq -r .updated_at <<<"$seen")" < "$3" ]]; then
        return 0
      fi
    fi
    sleep 5
  done
  echo "last seen: ${seen:-nothing}"
  return 1
}

# `wait_away MACHINE`: the machine's presence is not `online` (the workspace slept).
wait_away() {
  local deadline=$(( $(date +%s) + WAIT_S )) state=""
  while (( $(date +%s) < deadline )); do
    if [[ "$(api GET /v1/machines)" == 200 ]]; then
      state=$(jq -r --arg m "$1" '.machines[]? | select(.machine_id == $m) | .presence.state' "$body")
      [[ -n "$state" && "$state" != online ]] && { echo "$state"; return 0; }
    fi
    sleep 5
  done
  echo "still ${state:-unknown}"
  return 1
}

name="wake-check-$(date +%s)"
create=$(jq -nc --arg name "$name" --arg repo "$REPO" --argjson ms "$(( SLEEP_AFTER_S * 1000 ))" \
  '{name:$name, test_model:true, sleep_after_ms:$ms, repos:[{repo:$repo}], github:"github_app",
    task:{prompt:"run the demo", agent:"teumi"}}')
started=$(now)
code=$(api POST /v1/workspaces "$create")
[[ "$code" == 200 || "$code" == 201 ]] || fail "create answered $code: $(head -c 400 "$body")"
ws=$(jq -r '.workspace.workspace_id // empty' "$body")
machine=$(jq -r '.workspace.machine_id // empty' "$body")
thread=$(jq -r '.thread_id // .workspace.launch_thread_id // empty' "$body")
# From here on every exit, a failure or Ctrl-C included, stops and deletes this run's workspace,
# so a rerun after a failure starts clean (each run makes its own, named wake-check-<time>).
cleanup() {
  if [[ -n "$ws" ]]; then
    api DELETE "/v1/workspaces/$ws/runner" >/dev/null || true
    api DELETE "/v1/workspaces/$ws" >/dev/null || true
    echo "workspace $ws stopped and deleted${thread:+; thread $thread kept for its events and trace}"
  fi
  rm -f "$body"
}
trap cleanup EXIT
trap 'exit 130' INT TERM
[[ -n "$ws" && -n "$thread" ]] || fail "create gave no workspace or thread: $(jq -c '{kind, launch_error}' "$body")"
echo "1. workspace $ws, task thread $thread"

wait_status "$thread" done "$started" || fail "the first task did not end"
echo "1. the first task ended"

away=$(wait_away "$machine") || fail "the workspace did not sleep: $away"
echo "2. the workspace slept (machine $away)"

sent=$(now)
prompt=$(jq -nc --arg t "tk_wake_$(date +%s)" --arg m "msg_wake_$(date +%s)" \
  '{task_id:$t, message_id:$m, parts:[{type:"text", text:"run the demo again"}]}')
asked=$(date +%s)
code=$(api POST "/v1/threads/$thread/prompts" "$prompt")
answered=$(( $(date +%s) - asked ))
[[ "$code" == 200 || "$code" == 202 ]] || fail "the second message answered $code: $(head -c 400 "$body")"
echo "3. the second message was taken in ${answered}s: $(jq -c . "$body")"
# Dec 30 (PR 219): the hub answers once the message is stored, before the wake, which takes
# far longer (a start of the container, its backups and the sign-in).
[[ $answered -le $ANSWER_MAX_S ]] || fail "the second message took ${answered}s to be taken (more than ${ANSWER_MAX_S}s): the hub waited for the wake"

wait_status "$thread" done "$sent" || fail "the second message woke nothing that ran to its end"
echo "3. the second task ran to its end after the wake"
echo "PASS"
