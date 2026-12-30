#!/usr/bin/env bash
# The restart check (Dec 29, PRs 198, 204 and 212): on a real hub, a cloud task whose computer
# goes away in the middle of a turn, and comes back with only a fresh disk, must end that turn
# with a reason, and the next message must run, sent again with the conversation as a note.
#
#   1. makes a workspace with Teumi on the person's own sign-in, whose task runs `sleep 150`;
#   2. once the command has started, stops the workspace (the container goes, with its disk and
#      no backup kept) and starts it again;
#   3. waits for the lost turn to end with `runner_restarted`;
#   4. sends a second message and waits for it to run: the hub writes `session_lost` and
#      `message_resent`, and the task ends;
#   5. stops and deletes the workspace, and leaves the thread, so its events can still be read.
#
# Cost: one billed container for about 5 minutes, started twice, a few cents; and two short
# answers on the person's own model plan. Nothing runs it by itself.
#
# Needs LOGIN_FROM, the id of the person's workspace whose sign-in the test's workspace copies
# (as the page does with "Copy my sign-in"), and HUB_URL (https://...) and SM_TOKEN (an owner or admin session token of that hub) in the
# environment. The token is sent in a header from stdin, never on the command line, and never
# printed. REPO (default howlerops/laelaps-signin-test) must be reachable by the hub's GitHub App.
# Prints one line per step and PASS or FAIL; exits non-zero on FAIL.
set -euo pipefail
: "${HUB_URL:?set HUB_URL to the hub (https://...)}"
: "${SM_TOKEN:?set SM_TOKEN to an owner or admin session token}"
[[ "$HUB_URL" =~ ^https://[A-Za-z0-9.-]+(:[0-9]+)?$ ]] || { echo "HUB_URL must be https://host" >&2; exit 2; }
REPO="${REPO:-howlerops/laelaps-signin-test}"
: "${LOGIN_FROM:?set LOGIN_FROM to the id of the workspace whose sign-in the test copies}"
[[ "$LOGIN_FROM" =~ ^ws_[0-9a-f]{32}$ ]] || { echo "LOGIN_FROM must be a workspace id (ws_...)" >&2; exit 2; }
SLEEP_AFTER_S="${SLEEP_AFTER_S:-60}"
WAIT_S="${WAIT_S:-600}"
command -v jq >/dev/null || { echo "jq is needed" >&2; exit 2; }
body=$(mktemp)
trap 'rm -f "$body"' EXIT

# `api METHOD PATH [JSON]`: the HTTP status on stdout, the answer in $body.
api() {
  # macOS has bash 3.2, where an empty array under `set -u` is an error: no array here.
  local key="short-check-$(date +%s)-$RANDOM$RANDOM"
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


# `wait_export THREAD TEXT`: the thread's events (GET /v1/threads/{id}/export) hold TEXT.
wait_export() {
  local deadline=$(( $(date +%s) + WAIT_S ))
  while (( $(date +%s) < deadline )); do
    if [[ "$(api GET "/v1/threads/$1/export")" == 200 ]] && grep -qF -- "$2" "$body"; then
      return 0
    fi
    sleep 5
  done
  return 1
}

# Every exit, a failure or Ctrl-C included, stops and deletes this run's workspace.
ws="" thread=""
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

# `create JSON`: makes the workspace and its task, and sets ws, machine and thread.
create() {
  local code
  code=$(api POST /v1/workspaces "$1")
  [[ "$code" == 200 || "$code" == 201 ]] || fail "create answered $code: $(head -c 400 "$body")"
  ws=$(jq -r '.workspace.workspace_id // empty' "$body")
  machine=$(jq -r '.workspace.machine_id // empty' "$body")
  thread=$(jq -r '.thread_id // .workspace.launch_thread_id // empty' "$body")
  [[ -n "$ws" && -n "$thread" ]] || fail "create gave no workspace or thread: $(jq -c '{kind, launch_error}' "$body")"
}

started=$(now)
create "$(jq -nc --arg name "restart-check-$(date +%s)" --arg repo "$REPO" --arg from "$LOGIN_FROM" \
  '{name:$name, sleep_after_ms:1800000, repos:[{repo:$repo}], github:"github_app", login_from:$from,
    task:{prompt:"Run the shell command `sleep 150` and wait for it, then answer with the single word finished.", agent:"teumi"}}')"
echo "1. workspace $ws, task thread $thread"

wait_export "$thread" '"ToolCallStart"' || fail "the command never started: $(head -c 400 "$body")"
echo "1. the command started"

code=$(api DELETE "/v1/workspaces/$ws/runner")
[[ "$code" == 200 ]] || fail "the stop answered $code: $(head -c 400 "$body")"
# The start the page uses, which copies the sign-in again (the bare runner route does not).
code=$(api POST "/v1/workspaces/$ws/start" '{}')
[[ "$code" == 200 || "$code" == 201 ]] || fail "the start answered $code: $(head -c 400 "$body")"
echo "2. the workspace was stopped mid-turn and started again on a fresh disk"

wait_export "$thread" '"code":"runner_restarted"' || fail "the lost turn did not end with its reason"
echo "3. the lost turn ended: $(grep -o '"message":"The workspace restarted[^"]*"' "$body" | head -1)"

sent=$(now)
prompt=$(jq -nc --arg t "tk_restart_$(date +%s)" --arg m "msg_restart_$(date +%s)" \
  '{task_id:$t, message_id:$m, parts:[{type:"text", text:"Are you still there? Answer with the single word here."}]}')
code=$(api POST "/v1/threads/$thread/prompts" "$prompt")
[[ "$code" == 200 || "$code" == 202 ]] || fail "the second message answered $code: $(head -c 400 "$body")"
wait_status "$thread" done "$sent" || fail "the second message did not run to its end"
wait_export "$thread" '"message_resent"' || fail "the second message ran without the earlier turns as a note"
grep -qF '"session_lost"' "$body" || fail "no session_lost before the resend"
echo "4. the second message ran, sent again with the earlier turns as a note"
echo "PASS"
