#!/usr/bin/env bash
# The last step of .github/workflows/talks-deploy.yml: IMAGE is built and tried. Never prints the key.
set -euo pipefail
cd "$(dirname "$0")/../../.."

worker() { npx --yes wrangler@4.154.0 secret "$@" --config crates/a2a-worker/wrangler.toml --env production; }
url=https://$APP.fly.dev

on_fly=$(flyctl secrets list -a "$APP" --json | jq 'any(.[]; (.name // .Name) == "TALKS_KEY")')
on_worker=$(worker list --format json | jq 'any(.[]; .name == "TALKS_KEY")')
key=""
if [[ $on_fly != true || $on_worker != true ]]; then
  # The two are never read back, so where one is missing both get a new one.
  key=$(openssl rand -hex 32)
  echo "::add-mask::$key"
  printf 'TALKS_KEY=%s\n' "$key" | flyctl secrets import --stage -a "$APP"
fi

# A new app has no address, and flyctl deploy gives it none here. These two are free.
if [[ $(flyctl ips list -a "$APP" --json | jq 'length') == 0 ]]; then
  flyctl ips allocate-v4 --shared -a "$APP"
  flyctl ips allocate-v6 -a "$APP"
fi

flyctl auth docker
docker push --quiet "$IMAGE"
flyctl deploy --config deploy/fly/talks/fly.toml --image "$IMAGE" --ha=false --yes

echo "== it answers"
# A new address takes a while to be known everywhere.
curl -fsS --retry 40 --retry-delay 5 --retry-all-errors --max-time 30 "$url/healthz"; echo
# A job about an address that isn't the hub's: 401 for who doesn't have the key, 400 for who does. Neither
# is read.
body='{"id":"check","recording":"https://example.com/","report_to":"https://example.com/"}'
job() {
  curl -sS --max-time 30 -o /dev/null -w '%{http_code}' -H "x-talks-time: $1" -H "x-talks-signature: $2" \
    --data-raw "$body" "$url/v1/jobs"
}
now=$(date +%s)
code=$(job "$now" "$(printf '0%.0s' {1..64})")
[[ $code == 401 ]] || { echo "::error::a job that nobody signed was answered $code"; exit 1; }
if [[ -n $key ]]; then
  signature=$(printf 'talks-job-v1\n%s\n%s' "$now" "$body" | openssl dgst -sha256 -hmac "$key" -r | cut -d' ' -f1)
  code=$(job "$now" "$signature")
  [[ $code == 400 ]] || { echo "::error::a job signed with the key was answered $code"; exit 1; }
  printf '%s' "$key" | worker put TALKS_KEY
fi
echo "the reader is live"
