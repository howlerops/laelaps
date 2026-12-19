#!/usr/bin/env bash
# Registers a workspace image version in the hub from the owner's Mac, in one command (M4-001c;
# docs/ops/hub.md, "Workspace image versions"):
#
#   scripts/register-image.sh [<commit sha>] [--default] [--dry-run]
#
# <commit sha>  the main commit whose image to register (full or a prefix); default: the latest
#               main commit with a successful workspace-image run
# --default     also make it the org's default version (POST /v1/images/{tag}/default)
# --dry-run     stop after `cli image release --check`: nothing is uploaded or registered
#
# It finds the workspace-image run of that commit, downloads its SBOM (artifact
# workspace-image-sbom) to a temporary directory, reads the digest of
# registry.cloudflare.com/<account>/sm-workspace:<sha> with crane and short-lived pull credentials
# (wrangler, 5 minutes, kept in memory and a temporary DOCKER_CONFIG deleted on exit), writes
# release.json with the tag YYYY.MM.DD-<sha12> (the run's date, UTC), checks it with
# `cli image release --check`, and registers it with `cli image release` (which also uploads the
# SBOM to R2 with wrangler).
#
# The hub session: SM_SESSION_TOKEN and HUB_URL, else the one `laelaps ui login` keeps in the macOS
# Keychain (service `laelaps`, else an older `sm`'s `sm`; account `user-session`: JSON with .token and .hub); it must be an org
# owner or admin. The token goes only into the environment of the one `cli image release`
# process and, for --default, to curl on stdin as a header. Nothing secret is printed.
#
# Needs gh (signed in), jq, crane, cargo, and wrangler from workers/workspace (`npm ci` there if
# it is missing) signed in to the Cloudflare account (`wrangler login`, or CLOUDFLARE_API_TOKEN).
# CLOUDFLARE_ACCOUNT_ID: optional, else taken from the registry credentials.
set -euo pipefail

sha=""
make_default=0
dry_run=0
for arg in "$@"; do
  case "$arg" in
    --default) make_default=1 ;;
    --dry-run) dry_run=1 ;;
    -h | --help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
    -*) echo "unknown option: $arg" >&2; exit 2 ;;
    *) [ -z "$sha" ] || { echo "one commit at most" >&2; exit 2; }; sha="$arg" ;;
  esac
done
[ -z "$sha" ] || [[ "$sha" =~ ^[0-9a-f]{7,40}$ ]] || { echo "not a commit sha: $sha" >&2; exit 2; }

root="$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"
cd "$root"
for tool in gh jq crane cargo npm; do
  command -v "$tool" >/dev/null || { echo "missing $tool" >&2; exit 2; }
done
if [ ! -x workers/workspace/node_modules/.bin/wrangler ]; then
  echo "installing workers/workspace packages (npm ci --ignore-scripts)"
  (cd workers/workspace && npm ci --ignore-scripts --no-audit --no-fund >/dev/null)
fi
wrangler() { (cd "$root/workers/workspace" && npx --no-install wrangler "$@"); }

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# 1. The workspace-image run.
runs="$(gh run list --workflow workspace-image.yml --branch main --status success --limit 100 \
  --json databaseId,headSha,createdAt,event,url)"
run="$(printf '%s' "$runs" | jq -c --arg s "$sha" \
  '[.[] | select(.event != "pull_request") | select($s == "" or (.headSha | startswith($s)))] | first // empty')"
[ -n "$run" ] || { echo "no successful workspace-image run on main${sha:+ for $sha} (in the last 100)" >&2; exit 1; }
run_id="$(jq -r .databaseId <<< "$run")"
sha="$(jq -r .headSha <<< "$run")"
run_date="$(jq -r .createdAt <<< "$run")"
tag="$(printf '%s' "${run_date:0:10}" | tr - .)-${sha:0:12}"
echo "run:    $(jq -r .url <<< "$run") ($run_date)"
echo "commit: $sha"
echo "tag:    $tag"

# 2. The SBOM.
gh run download "$run_id" -n workspace-image-sbom -D "$tmp" >/dev/null
[ -f "$tmp/sbom.spdx.json" ] || { echo "the run's workspace-image-sbom artifact has no sbom.spdx.json" >&2; exit 1; }

# 3. The digest, with short-lived pull credentials (never printed or written outside $tmp).
creds="$(wrangler containers registries credentials registry.cloudflare.com --pull --expiration-minutes 5 --json 2>/dev/null)" ||
  { echo "could not get registry credentials (is wrangler signed in? npx wrangler login in workers/workspace)" >&2; exit 1; }
user="$(printf '%s' "$creds" | jq -r '.username // empty')"
account="${CLOUDFLARE_ACCOUNT_ID:-$(printf '%s' "$creds" | jq -r '.account_id // empty')}"
mkdir -m 700 "$tmp/docker"
printf '%s' "$creds" | jq -j '.password // empty' |
  DOCKER_CONFIG="$tmp/docker" crane auth login registry.cloudflare.com -u "$user" --password-stdin >/dev/null 2>&1 ||
  { unset creds; echo "crane auth login registry.cloudflare.com failed" >&2; exit 1; }
unset creds
[ -n "$account" ] || { echo "set CLOUDFLARE_ACCOUNT_ID (the registry credentials did not name the account)" >&2; exit 1; }
digest="$(DOCKER_CONFIG="$tmp/docker" crane digest "registry.cloudflare.com/$account/sm-workspace:$sha")" ||
  { echo "sm-workspace:$sha is not in the registry (did the run push it?)" >&2; exit 1; }
rm -rf "$tmp/docker"
[[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "unexpected digest: $digest" >&2; exit 1; }
echo "digest: $digest"

# 4. The release manifest, checked.
jq -n --arg tag "$tag" --arg digest "$digest" '{tag: $tag, digest: $digest, sbom: "sbom.spdx.json"}' > "$tmp/release.json"
cargo run -q -p cli -- image release --check "$tmp/release.json"
if [ "$dry_run" = 1 ]; then
  echo "dry run: nothing uploaded or registered"
  exit 0
fi

# 5. The hub session.
T="${SM_SESSION_TOKEN:-}"
HUB="${HUB_URL:-}"
unset SM_SESSION_TOKEN
if [ -z "$T" ] && command -v security >/dev/null 2>&1; then
  if KC="$(security find-generic-password -s laelaps -a user-session -w 2>/dev/null || security find-generic-password -s sm -a user-session -w 2>/dev/null)"; then
    T="$(printf '%s' "$KC" | jq -r '.token // empty' 2>/dev/null || true)"
    [ -n "$HUB" ] || HUB="$(printf '%s' "$KC" | jq -r '.hub // empty' 2>/dev/null || true)"
    unset KC
  fi
fi
case "$T" in
  smt_*) ;;
  *) echo "no hub session: run laelaps ui login, or set SM_SESSION_TOKEN and HUB_URL. Nothing was registered." >&2; exit 2 ;;
esac
HUB="${HUB%/}"
[ -n "$HUB" ] || { echo "set HUB_URL. Nothing was registered." >&2; exit 2; }

# 6. Register (uploads the SBOM to R2 and POSTs /v1/images). The token is in this one process's
# environment only.
HUB_URL="$HUB" SM_HUB_TOKEN="$T" cargo run -q -p cli -- image release "$tmp/release.json"

if [ "$make_default" = 1 ]; then
  reply="$(printf 'Authorization: Bearer %s\n' "$T" |
    curl -sS -X POST -H @- -w '\n%{http_code}' "$HUB/v1/images/$tag/default")"
  code="$(tail -n1 <<< "$reply")"
  [ "$code" = 200 ] || { echo "POST /v1/images/$tag/default: HTTP $code: $(sed '$d' <<< "$reply")" >&2; T=""; exit 1; }
  echo "default: $tag"
fi
T=""

# 7. Next steps.
pinned="$(gh variable get WORKSPACE_IMAGE_DIGESTS 2>/dev/null || true)"
deployed="$(gh run list --workflow deploy-workspace.yml --branch main --status success --limit 20 \
  --json createdAt -q "[.[] | select(.createdAt > \"$run_date\")] | length" 2>/dev/null || echo "?")"
cat <<EOF

Registered $tag ($digest).
Next:
- It starts once the Workspace Worker is deployed with it. deploy-workspace does that for the
  images of the last 10 main commits (workspace-image dispatches it after each push);
  successful deploy-workspace runs on main since this image run: $deployed.
  For an older version, add the digest to the repo variable WORKSPACE_IMAGE_DIGESTS
  (space-separated) and run deploy-workspace: gh workflow run deploy-workspace.yml --ref main
- Check it: IMAGE=$tag scripts/live-hub-check.sh
EOF
if [[ " $pinned " == *" $digest "* ]]; then
  echo "- Its digest is pinned in WORKSPACE_IMAGE_DIGESTS: it stays startable."
else
  echo "- Only main's last 10 commits' images are deployed automatically. To keep this version"
  echo "  startable after that (always for the default, and while workspaces use it), pin it:"
  echo "  gh variable set WORKSPACE_IMAGE_DIGESTS --body \"$(echo "$pinned $digest" | xargs)\""
fi
[ "$make_default" = 1 ] || echo "- Make it the default for new workspaces: scripts/register-image.sh $sha --default"
