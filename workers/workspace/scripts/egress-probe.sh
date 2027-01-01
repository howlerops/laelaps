#!/usr/bin/env bash
# The egress probe (sandbox-spike.yml, spike `egress-probe`): on the deployed preview Worker,
# starts one idle workspace on DIGEST with the outbound handler on and api.anthropic.com
# allowed, then asks api.anthropic.com from inside it with each kind of HTTPS client a task uses:
# curl (OpenSSL), Node (Claude Code), and Teumi (Rust, rustls with native roots), with no
# credential (a placeholder key: an answer of 401 means the connection worked). It also prints
# the interception CA's and the presented leaf certificate's fields (no private key exists in
# the container), and how the host resolves. Prints one JSON object. Needs SM_SPIKE_URL,
# SM_SPIKE_TOKEN and DIGEST (sha256:<64 hex>).
set -euo pipefail

[[ "${DIGEST:-}" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "DIGEST must be sha256:<64 hex>" >&2; exit 1; }
: "${SM_SPIKE_URL:?}" "${SM_SPIKE_TOKEN:?}"
INSTANCE="${INSTANCE:-standard-2}"

ws="sm-egress-$(openssl rand -hex 4)"
body=$(mktemp)
trap 'rm -f "$body"' EXIT

# Cloudflare's own edge can answer a request to a just-deployed preview Worker with a bare
# "error code: 10xx" (1042, 1104 seen on Dec 28) before the Worker runs at all: try such a call
# again, up to 3 times, 2 s apart. Any answer from the Worker itself counts as it is.
rpc_once() {
  printf 'header = "authorization: Bearer %s"\n' "$SM_SPIKE_TOKEN" |
    curl -sS -K - -o "$body" -w '%{http_code}' -X POST \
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

# The answer as JSON: a body that isn't JSON (a platform error page, "error code: 1101") comes back
# as its first 2000 characters in a string, so the probe still prints one object that says what it got.
answer() { jq -c '.error // .value // .' "$body" 2>/dev/null || head -c 2000 "$body" | jq -Rs .; }
asjson() { jq -e . "$body" >/dev/null 2>&1 && cat "$body" || head -c 2000 "$body" | jq -Rs '{error:{code:"not_json",message:.}}'; }

ok=0
for _ in $(seq 1 60); do
  if [[ "$(rpc status '{}')" == 200 ]]; then ok=$((ok + 1)); else ok=0; fi
  [[ $ok -ge 5 ]] && break
  sleep 1
done

CA=/etc/cloudflare/certs/cloudflare-containers-ca.crt
CAENV="{\"SSL_CERT_FILE\":\"$CA\",\"NODE_EXTRA_CA_CERTS\":\"$CA\",\"CURL_CA_BUNDLE\":\"$CA\",\"HOME\":\"/tmp/probe-home\",\"TEUMI_DEFAULT_PROVIDER\":\"anthropic\",\"ANTHROPIC_API_KEY\":\"x\",\"RUST_LOG\":\"debug\"}"
results=()
# run <name> <shell script>: exec `sh -c` with the CA env, keep exit code and clipped output.
run() {
  local cmd
  cmd=$(jq -nc --arg s "$2" --argjson env "$CAENV" '{cmd:["sh","-c",$s],env:$env}')
  local code
  code=$(rpc exec "$cmd")
  results+=("$(asjson | jq -c --arg name "$1" --arg code "$code" '{case:$name,status:($code|tonumber),exit:(.value.exitCode // null),stdout:((.value.stdout // "")[-3000:]),stderr:((.value.stderr // "")[-3000:]),error:(.error // null)}')")
}

start=$(jq -nc --arg image "$DIGEST" --arg inst "$INSTANCE" '{image:$image,instance:$inst,mode:"idle",egress:["api.anthropic.com","github.com"]}')
startcode=$(rpc start "$start")
startbody=$(answer)
if [[ "$startcode" == 200 ]]; then
  run agents 'sm --version && teumi --version && claude --version'
  # M7-012e: Teumi's own file tools write in a repo folder with no question (its built-in test
  # model, no sign-in, no network): the same write a no-questions task makes.
  run teumi_writes 'export HOME=$(mktemp -d); d=/tmp/tw/repo && rm -rf /tmp/tw && mkdir -p $d && git init -q $d && cd $d && (timeout 60 teumi --provider mock --yolo "run the demo" > /tmp/tw/out 2>&1; echo "exit $?" >> /tmp/tw/out; true) && if test -s demo-output.txt; then echo "wrote demo-output.txt"; else echo "no file written"; ls -A; tail -c 1500 /tmp/tw/out; fi'
  # M4-014d: the commit check, and the push check outside the container (github.com allowed, no
  # credential: a push the handler lets through gets GitHub's own refusal, one it stops gets ours).
  run commit_check 'export HOME=/tmp/probe-home; d=/tmp/cc && rm -rf $d && git init -q $d && cd $d && git config user.email p@p && git config user.name p && printf "k=%s\n" "sk-""ant-oat01-$(printf FAKE%.0s $(seq 1 12))" > leak.txt && git add leak.txt && (git commit -qm leak 2>&1 | head -1; true)'
  run instruction_check 'export HOME=/tmp/probe-home; d=/tmp/ic && rm -rf $d && git init -q $d && cd $d && git config user.email p@p && git config user.name p && echo "# rules" > AGENTS.md && git add AGENTS.md && (git commit -qm rules 2>&1 | head -1; true)'
  # Jan 1: files in new folders, four deep and in a folder moved into new folders, each checked.
  run commit_check_nested 'export HOME=/tmp/probe-home; d=/tmp/ccn && rm -rf $d && git init -q $d && cd $d && git config user.email p@p && git config user.name p && mkdir -p a/b/c/d && echo "machine example.invalid" > a/b/c/d/.netrc && git add -A && (git commit -qm n 2>&1 | head -1; true)'
  run instruction_check_nested 'export HOME=/tmp/probe-home; d=/tmp/icn && rm -rf $d && git init -q $d && cd $d && git config user.email p@p && git config user.name p && mkdir -p src && echo hi > src/a.txt && git add -A && git commit -qm base && mkdir -p moved/deep && git mv src moved/deep/src && echo "# rules" > moved/deep/src/AGENTS.md && git add -A && (git commit -qm rules 2>&1 | head -1; true)'
  run push_check 'export HOME=/tmp/probe-home; d=/tmp/pc && rm -rf $d && git init -q $d && cd $d && git config user.email p@p && git config user.name p && printf "k=%s\n" "sk-""ant-oat01-$(printf FAKE%.0s $(seq 1 12))" > leak.txt && git add leak.txt && git commit -q --no-verify -m leak && c=$(git rev-parse HEAD) && { l="0000000000000000000000000000000000000000 $c refs/heads/probe"; printf "%04x%s0000" $((${#l}+4)) "$l"; echo $c | git pack-objects --stdout --revs -q; } > /tmp/pc.body && curl -sS -w "\n%{http_code}\n" -X POST -H "content-type: application/x-git-receive-pack-request" --data-binary @/tmp/pc.body https://github.com/howlerops/laelaps-signin-test.git/git-receive-pack | tail -c 400'
  run push_clean 'export HOME=/tmp/probe-home; d=/tmp/pk && rm -rf $d && git init -q $d && cd $d && git config user.email p@p && git config user.name p && echo hi > a.txt && git add a.txt && git commit -qm ok && c=$(git rev-parse HEAD) && { l="0000000000000000000000000000000000000000 $c refs/heads/probe"; printf "%04x%s0000" $((${#l}+4)) "$l"; echo $c | git pack-objects --stdout --revs -q; } > /tmp/pk.body && curl -sS -o /dev/null -w "%{http_code}\n" -X POST -H "content-type: application/x-git-receive-pack-request" --data-binary @/tmp/pk.body https://github.com/howlerops/laelaps-signin-test.git/git-receive-pack'
  run curl 'curl -sS -o /dev/null -w "%{http_code} %{http_version}\n" -X POST https://api.anthropic.com/v1/messages -H "content-type: application/json" -d "{}"'
  run curl_http 'curl -sS -w "\n%{http_code}\n" -X POST http://api.anthropic.com/v1/messages -H "content-type: application/json" -d "{}" | tail -c 300'
  run teumi 'cd /tmp && timeout 90 teumi --verbose "say hi" 2>&1 | tail -3'
  run teumi_http 'cd /tmp && ANTHROPIC_BASE_URL=http://api.anthropic.com timeout 90 teumi --verbose "say hi" 2>&1 | tail -3'
  # Dec 29: the hub's tools (MCP), the way the runner hands them to an agent. No token goes along, so the
  # hub's own refusal means that they can be reached.
  run hub_tools 'curl -sS -w "\n%{http_code}\n" -X POST http://hub.internal/mcp/fleet -H "content-type: application/json" -d "{}" | tail -c 300'
  rpc stop '{}' >/dev/null || true
fi
printf '{"workspace":"%s","start":%s,"start_status":%s,"cases":[%s]}\n' "$ws" "$startbody" "$startcode" "$(IFS=,; echo "${results[*]}")"
