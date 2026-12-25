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

rpc() {
  printf 'header = "authorization: Bearer %s"\n' "$SM_SPIKE_TOKEN" |
    curl -sS -K - -o "$body" -w '%{http_code}' -X POST \
      -H 'content-type: application/json' --data "$2" "$SM_SPIKE_URL/w/$ws/rpc/$1"
}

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
  results+=("$(jq -c --arg name "$1" --arg code "$code" '{case:$name,status:($code|tonumber),exit:(.value.exitCode // null),stdout:((.value.stdout // "")[-3000:]),stderr:((.value.stderr // "")[-3000:]),error:(.error // null)}' "$body")")
}

start=$(jq -nc --arg image "$DIGEST" --arg inst "$INSTANCE" '{image:$image,instance:$inst,mode:"idle",egress:["api.anthropic.com"]}')
startcode=$(rpc start "$start")
startbody=$(jq -c '.error // .value' "$body")
if [[ "$startcode" == 200 ]]; then
  run whoami 'id; echo PATH=$PATH; ls -l /etc/cloudflare/certs/'
  run resolve 'getent ahosts api.anthropic.com | head -5'
  run ca 'openssl x509 -in '"$CA"' -noout -text 2>&1 | sed -n "1,60p"'
  run leaf 'openssl s_client -connect api.anthropic.com:443 -servername api.anthropic.com -showcerts </dev/null 2>&1 | openssl x509 -noout -text 2>&1 | sed -n "1,60p"'
  run alpn 'openssl s_client -connect api.anthropic.com:443 -servername api.anthropic.com -alpn h2,http/1.1 </dev/null 2>&1 | grep -iE "ALPN|Verify return|Protocol|Cipher" | head'
  run curl 'curl -sS -o /dev/null -w "%{http_code} %{http_version}\n" -X POST https://api.anthropic.com/v1/messages -H "content-type: application/json" -d "{}"'
  run node 'node -e "fetch(\"https://api.anthropic.com/v1/messages\",{method:\"POST\",body:\"{}\",headers:{\"content-type\":\"application/json\"}}).then(r=>console.log(r.status)).catch(e=>{console.log(String(e), e.cause&&String(e.cause));process.exit(1)})"'
  run teumi 'mkdir -p /tmp/probe-home && cd /tmp && timeout 90 teumi --version && timeout 90 teumi "say hi" 2>&1 | tail -40'
  run tls_variants 'S="openssl s_client -connect api.anthropic.com:443 -servername api.anthropic.com"; for v in "-alpn http/1.1" "-tls1_3 -groups X25519" "-tls1_3 -groups P-256" "-tls1_2" "-tls1_3 -no_ticket -alpn http/1.1 -groups X25519:P-256:P-384"; do echo "== $v"; $S $v </dev/null 2>&1 | grep -iE "Verify return code|ALPN|Protocol  :|error|alert" | head -4; done'
  run curl_variants 'for f in "--http1.1" "--tlsv1.3" "--tlsv1.2 --tls-max 1.2" "-6 --http1.1" "-4 --http1.1"; do echo "== $f: $(curl -sS $f -o /dev/null -w "%{http_code} %{remote_ip}" -X POST https://api.anthropic.com/v1/messages -H "content-type: application/json" -d "{}" 2>&1)"; done'
  run teumi_http 'cd /tmp && ANTHROPIC_BASE_URL=http://api.anthropic.com timeout 90 teumi --verbose "say hi" 2>&1 | tail -6'
  rpc stop '{}' >/dev/null || true
fi
printf '{"workspace":"%s","start":%s,"start_status":%s,"cases":[%s]}\n' "$ws" "$startbody" "$startcode" "$(IFS=,; echo "${results[*]}")"
