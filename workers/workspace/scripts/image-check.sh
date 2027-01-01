#!/usr/bin/env bash
# The image check (M4-001f, sandbox-spike spike `image-check`, run by promote-image.yml before a
# new workspace image becomes the default): reads egress-probe.sh's JSON on stdin and exits 0 only
# when the image started, its agents run (`sm`, `teumi`, `claude --version`), its commit check
# refuses a made-up token, the outbound handler refuses a push with one and lets a clean push on
# (M4-014d), curl reaches
# api.anthropic.com over HTTPS and over the plain-HTTP leg, Teumi reaches it over that leg, and the
# hub's tools answer at hub.internal.
# A placeholder key is used, so "reaches" means Anthropic's own 401. With WAKE_JSON (wake-probe.sh),
# also that a workspace on the image sleeps, wakes and gets its files back (M0-011c). Prints what failed.
set -euo pipefail
json=$(cat)
fail=0
check() { # check <what> <jq filter that must be true>
  if printf '%s' "$json" | jq -e "$2" >/dev/null 2>&1; then
    echo "ok:   $1"
  else
    echo "FAIL: $1"
    fail=1
  fi
}
case_out() { printf '.cases[] | select(.case == "%s") | ((.stdout // "") + (.stderr // ""))' "$1"; }
check "the workspace started on the image" '.start_status == 200'
check "sm, teumi and claude run" '.cases[] | select(.case == "agents") | .exit == 0'
check "Teumi writes a file in a repo folder with no question" "$(case_out teumi_writes) | test(\"wrote demo-output.txt\")"
check "curl reaches Anthropic over HTTPS" "$(case_out curl) | startswith(\"401\")"
check "plain HTTP to Anthropic leaves as HTTPS" "$(case_out curl_http) | test(\"authentication_error\")"
check "Teumi reaches Anthropic" "$(case_out teumi_http) | test(\"\\\\(401\\\\)|401 Unauthorized\")"
check "a commit that adds a credential is refused in the workspace" "$(case_out commit_check) | test(\"Laelaps refused this commit\")"
check "a commit that changes AGENTS.md without a yes is refused" "$(case_out instruction_check) | test(\"changes AGENTS.md\")"
check "a credential file four new folders deep is refused" "$(case_out commit_check_nested) | test(\"Laelaps refused this commit: it adds a .netrc file\")"
check "an AGENTS.md in a folder moved into new folders needs a yes" "$(case_out instruction_check_nested) | test(\"changes moved/deep/src/AGENTS.md\")"
check "a push that carries a credential is refused before it leaves" "$(case_out push_check) | test(\"Laelaps refused this push\")"
check "a clean push goes on to GitHub" "$(case_out push_clean) | test(\"^(401|403|404)\")"
check "the hub's tools can be reached from the workspace" "$(case_out hub_tools) | test(\"\\n401\")"
# M0-011c: the wake probe's JSON (WAKE_JSON), when given: a sleep then a runner-mode wake.
if [[ -n "${WAKE_JSON:-}" ]]; then
  wake=$(cat "$WAKE_JSON")
  wcheck() {
    if jq -e "$2" >/dev/null 2>&1 <<<"$wake"; then echo "ok:   $1"; else echo "FAIL: $1"; fail=1; fi
  }
  wcheck "a workspace on the image goes to sleep" '.steps[] | select(.step == "asleep") | .answer.asleep == true'
  wcheck "it wakes, with every sleep folder restored" '.steps[] | select(.step == "wake") | .status == 200'
  wcheck "its files come back after the wake" '.steps[] | select(.step == "files_back") | (.answer.stdout // "") | test("hello")'
  wcheck "a full copy of it starts with its files (M4-013a)" '[.steps[] | select(.step == "fork_files") | (.answer.stdout // "") | test("hello")] | any'
  if [[ $fail -ne 0 ]]; then jq -c '.steps[] | select(.step == "wake" or .step == "status" or .step == "fork_start" or .step == "fork_files") | .answer' <<<"$wake" | head -c 3000; echo; fi
fi
exit "$fail"
