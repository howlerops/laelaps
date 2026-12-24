#!/usr/bin/env bash
# Registers a pushed workspace image version in the hub for every org, from CI (M4-001e;
# .github/workflows/workspace-image.yml, docs/ops/hub.md "Workspace image versions"):
#
#   workers/workspace/scripts/register-image-ci.sh <commit sha> <sbom.spdx.json>
#
# Run from workers/workspace after `wrangler containers push sm-workspace:<sha>`. It:
#
# 1. reads the digest of registry.cloudflare.com/<account>/sm-workspace:<sha> with crane, logged
#    in with short-lived pull credentials (`wrangler containers registries credentials --pull
#    --expiration-minutes 5`) that live only in this process and a temporary DOCKER_CONFIG
#    deleted on exit, masked in GitHub Actions and never printed;
# 2. uploads the SBOM to R2 at <bucket>/sboms/<tag>.spdx.json, the key `cli image release` and
#    scripts/register-image.sh use (bucket $SM_SBOM_BUCKET, default sm-workspace-backups);
# 3. records the version in the hub's D1 for every org (`SELECT id FROM orgs`):
#    `INSERT OR IGNORE INTO image_versions (org_id, tag, digest, sbom_r2_key)`, with an
#    `image.register` audit row for each org that did not have it. It never touches
#    `is_default`: the owner makes a version the default in the app (Settings, "Workspace image")
#    or with scripts/register-image.sh --default.
#
# The tag is YYYY.MM.DD-<sha12> (UTC today, or $IMAGE_DATE), as register-image.sh makes it.
# `wrangler d1 execute` takes no bind parameters, so the SQL is built only from values checked
# against fixed patterns first: the tag ([0-9.]-[0-9a-f]), the digest (sha256:<64 hex>) and the
# key (sboms/<tag>.spdx.json). Exit 0 when registered; anything else exits non-zero with what
# failed on stderr, and the workflow only warns (the push still counts).
#
# Needs jq, crane, and wrangler with CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID. $WRANGLER
# and $CRANE override the commands, $HUB_WRANGLER_CONFIG the hub's wrangler.toml (default
# ../../crates/hub/wrangler.toml) and $HUB_ENV its environment (default production);
# scripts/test-register-image-ci.sh uses fakes.
set -euo pipefail

[ $# -eq 2 ] || { echo "usage: register-image-ci.sh <commit sha> <sbom.spdx.json>" >&2; exit 2; }
sha="$1"
sbom="$2"
repo="sm-workspace"
registry="registry.cloudflare.com"
bucket="${SM_SBOM_BUCKET:-sm-workspace-backups}"
hub_config="${HUB_WRANGLER_CONFIG:-../../crates/hub/wrangler.toml}"
hub_env="${HUB_ENV:-production}"
day="${IMAGE_DATE:-$(date -u +%Y.%m.%d)}"
read -r -a wrangler <<< "${WRANGLER:-npx --no-install wrangler}"
read -r -a crane <<< "${CRANE:-crane}"

fail() { echo "register-image-ci: $*" >&2; exit 1; }
[[ "$sha" =~ ^[0-9a-f]{40}$ ]] || fail "not a full commit sha"
[[ "$day" =~ ^[0-9]{4}\.[0-9]{2}\.[0-9]{2}$ ]] || fail "IMAGE_DATE must be YYYY.MM.DD"
[[ "$bucket" =~ ^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$ ]] || fail "SM_SBOM_BUCKET is not an R2 bucket name"
[[ "$hub_env" =~ ^[a-z0-9_-]{1,32}$ ]] || fail "HUB_ENV is not an environment name"
: "${CLOUDFLARE_ACCOUNT_ID:?CLOUDFLARE_ACCOUNT_ID is required}"
[[ "$CLOUDFLARE_ACCOUNT_ID" =~ ^[A-Za-z0-9_-]{1,64}$ ]] || fail "CLOUDFLARE_ACCOUNT_ID is not an account id"
[ -f "$sbom" ] || fail "no SBOM at $sbom"
[ -f "$hub_config" ] || fail "no hub wrangler config at $hub_config"

tag="$day-${sha:0:12}"
[[ "$tag" =~ ^[0-9]{4}\.[0-9]{2}\.[0-9]{2}-[0-9a-f]{12}$ ]] || fail "bad tag"
key="sboms/$tag.spdx.json"

# 1. The digest.
creds="$("${wrangler[@]}" containers registries credentials "$registry" --pull --expiration-minutes 5 --json)" ||
  fail "could not get registry pull credentials"
user="$(printf '%s' "$creds" | jq -r '.username // empty')"
pass="$(printf '%s' "$creds" | jq -r '.password // empty')"
unset creds
[ -n "$user" ] && [ -n "$pass" ] || fail "the registry credentials have no username or password"
[ -z "${GITHUB_ACTIONS:-}" ] || echo "::add-mask::$pass" >&2
dcfg="$(mktemp -d)"
# shellcheck disable=SC2064 # expand now: the directory is local
trap "rm -rf '$dcfg'" EXIT
if ! printf '%s' "$pass" | DOCKER_CONFIG="$dcfg" "${crane[@]}" auth login "$registry" -u "$user" --password-stdin >/dev/null 2>&1; then
  unset pass
  fail "crane auth login $registry failed"
fi
unset pass
digest="$(DOCKER_CONFIG="$dcfg" "${crane[@]}" digest "$registry/$CLOUDFLARE_ACCOUNT_ID/$repo:$sha" 2>/dev/null)" ||
  fail "$repo:${sha:0:12} is not in the registry"
rm -rf "$dcfg"
[[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "the registry gave no sha256 digest"
echo "image:  $repo:${sha:0:12} -> $digest" >&2
echo "tag:    $tag" >&2

# 2. The SBOM.
"${wrangler[@]}" r2 object put "$bucket/$key" --remote --file "$sbom" --content-type application/spdx+json >/dev/null ||
  fail "wrangler r2 object put $bucket/$key failed"
echo "sbom:   r2 $bucket/$key" >&2

# 3. The version, for every org. Only checked values are in the SQL.
sql="INSERT INTO audit_log (id, org_id, action, target_kind, target_id, detail_json) \
SELECT 'aud_' || lower(hex(randomblob(16))), o.id, 'image.register', 'image', '$tag', \
json_object('digest', '$digest', 'sbom_r2_key', '$key', 'by', 'workspace-image') FROM orgs o \
WHERE NOT EXISTS (SELECT 1 FROM image_versions v WHERE v.org_id = o.id AND v.tag = '$tag'); \
INSERT OR IGNORE INTO image_versions (org_id, tag, digest, sbom_r2_key) \
SELECT id, '$tag', '$digest', '$key' FROM orgs;"
"${wrangler[@]}" d1 execute DB --remote --env "$hub_env" --config "$hub_config" --command "$sql" >/dev/null ||
  fail "wrangler d1 execute (the INSERT into image_versions) failed"

# A tag registered before with another digest (a re-run that rebuilt the image) keeps its first
# digest: say so, since this one is then not what the version starts.
other=""
if out="$("${wrangler[@]}" d1 execute DB --remote --env "$hub_env" --config "$hub_config" --json \
    --command "SELECT DISTINCT digest FROM image_versions WHERE tag = '$tag'" 2>/dev/null)"; then
  other="$(printf '%s\n' "$out" | sed -n '/^\[/,$p' | jq -r '.[0].results[].digest' 2>/dev/null | grep -vxF "$digest" || true)"
fi
if [ -n "$other" ]; then
  echo "register-image-ci: $tag was registered before with another digest, which it keeps" >&2
  exit 3
fi
echo "registered $tag for every org (not the default: make it so in Settings, Workspace image)"
