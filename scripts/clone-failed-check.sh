#!/usr/bin/env bash
# The failed clone check (Dec 29, PR 198): on a real hub, a cloud task whose repo can't be cloned
# must say which repo and why on its page, and still end, never stay on Working.
#
#   1. makes a workspace on Teumi's built-in test model (no model is asked) whose one repo names
#      a branch that does not exist, so its clone fails;
#   2. waits for the task to end, and for its events to hold `repo_clone_failed` for that repo;
#   3. stops and deletes the workspace, and leaves the thread, so its events can still be read.
#
# Cost: one billed container for about 2 minutes, about a cent. Nothing runs it by itself.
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

# `wait_status THREAD "STATUS..." AFTER`: the thread's row reads one of the STATUSes, updated at or after AFTER.
wait_status() {
  local deadline=$(( $(date +%s) + WAIT_S )) seen=""
  while (( $(date +%s) < deadline )); do
    if [[ "$(api GET "/v1/threads?machine_id=$machine")" == 200 ]]; then
      seen=$(row "$1")
      if [[ -n "$seen" ]] && [[ " $2 " == *" $(jq -r .status <<<"$seen") "* ]] &&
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

branch="laelaps-no-such-branch-$(date +%s)"
started=$(now)
create "$(jq -nc --arg name "clone-check-$(date +%s)" --arg repo "$REPO" --arg branch "$branch" \
  '{name:$name, test_model:true, sleep_after_ms:600000, repos:[{repo:$repo, branch:$branch}],
    github:"github_app", task:{prompt:"run the demo", agent:"teumi"}}')"
echo "1. workspace $ws, task thread $thread, repo $REPO at branch $branch"

# A failed clone ends the task as failed (a RunError), which is the point: it never stays on Working.
wait_status "$thread" "done failed" "$started" || fail "the task did not end"
echo "2. the task ended"
wait_export "$thread" '"repo_clone_failed"' || fail "the page was not told that the clone failed"
grep -qF -- "$REPO" "$body" || fail "repo_clone_failed does not name $REPO"
echo "2. the page was told: $(grep -o '"name":"repo_clone_failed","value":{[^}]*}' "$body" | head -1)"
echo "PASS"
