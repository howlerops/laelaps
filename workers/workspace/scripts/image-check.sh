#!/usr/bin/env bash
# The image check (M4-001f, sandbox-spike spike `image-check`, run by promote-image.yml before a
# new workspace image becomes the default): reads egress-probe.sh's JSON on stdin and exits 0 only
# when the image started, its agents run (`sm`, `teumi`, `claude --version`), its commit check
# refuses a made-up token, the outbound handler refuses a push with one and lets a clean push on
# (M4-014d), curl reaches
# api.anthropic.com over HTTPS and over the plain-HTTP leg, and Teumi reaches it over that leg.
# A placeholder key is used, so "reaches" means Anthropic's own 401. Prints what failed.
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
check "a push that carries a credential is refused before it leaves" "$(case_out push_check) | test(\"Laelaps refused this push\")"
check "a clean push goes on to GitHub" "$(case_out push_clean) | test(\"^(401|403|404)\")"
exit "$fail"
