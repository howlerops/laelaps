#!/usr/bin/env bash
# Lists the workspace image digests the Workspace Worker should be deployed with, one per line on
# stdout, for add-image-digests.sh (docs/spikes/sandbox-lifecycle.md, "Image references"):
#
#   scripts/collect-image-digests.sh [<ref>] [sha256:<64 hex>...]
#
# First the pinned digests given as arguments (the repo variable WORKSPACE_IMAGE_DIGESTS, for
# older versions), then the digests of `sm-workspace:<sha>` for the last $RECENT_IMAGE_COMMITS
# (default 10) first-parent commits of <ref> (default HEAD) whose tag is in the Cloudflare
# registry (workspace-image.yml pushes one per main commit that changes the image). Deduplicated,
# at most $MAX_IMAGE_DIGESTS (default 90), pinned ones first.
#
# The registry is read with `wrangler containers images list --json`; the digests with `crane
# digest`, logged in with short-lived pull credentials (`wrangler containers registries
# credentials --pull --expiration-minutes 5`) that live only in this process and in a temporary
# DOCKER_CONFIG deleted on exit, masked in GitHub Actions and never printed. Fail safe: if the
# registry cannot be read, it warns and prints only the pinned digests, so a deploy still goes
# ahead with them (and the Worker's own image `workspace`). What it found goes to stderr.
#
# Needs git, jq, crane, and wrangler with CLOUDFLARE_API_TOKEN and CLOUDFLARE_ACCOUNT_ID.
# $WRANGLER and $CRANE override the commands (scripts/test-collect-image-digests.sh uses fakes).
set -euo pipefail

ref="HEAD"
if [ $# -gt 0 ] && [[ "$1" != sha256:* ]]; then
  ref="$1"
  shift
fi
recent="${RECENT_IMAGE_COMMITS:-10}"
max="${MAX_IMAGE_DIGESTS:-90}"
repo="${IMAGE_REPOSITORY:-sm-workspace}"
registry="${IMAGE_REGISTRY:-registry.cloudflare.com}"
read -r -a wrangler <<< "${WRANGLER:-npx --no-install wrangler}"
read -r -a crane <<< "${CRANE:-crane}"
[[ "$recent" =~ ^[0-9]+$ ]] || { echo "RECENT_IMAGE_COMMITS must be a number" >&2; exit 1; }
[[ "$max" =~ ^[0-9]+$ ]] || { echo "MAX_IMAGE_DIGESTS must be a number" >&2; exit 1; }

log() { echo "$*" >&2; }
warn() {
  if [ -n "${GITHUB_ACTIONS:-}" ]; then echo "::warning title=image digests::$*" >&2; else echo "warning: $*" >&2; fi
}

out=()
seen=" "
add() { # digest
  [[ "$seen" == *" $1 "* ]] && return 0
  seen+="$1 "
  out+=("$1")
}

for digest in "$@"; do
  [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "not a digest: $digest" >&2; exit 1; }
  add "$digest"
done
log "pinned: ${#out[@]} digest(s)"

# The registry part: prints "<sha> <digest>" lines, newest first; returns non-zero if the
# registry could not be read at all.
recent_digests() {
  local commits tags listing creds user pass dcfg sha digest
  commits="$(git rev-list --first-parent -n "$recent" "$ref")" || { warn "git rev-list $ref failed"; return 1; }
  [ -n "$commits" ] || return 0
  listing="$("${wrangler[@]}" containers images list --json --filter "(^|/)$repo\$")" || { warn "wrangler containers images list failed"; return 1; }
  # Wrangler prints the JSON alone with --json; skip anything before it all the same.
  tags="$(printf '%s\n' "$listing" | sed -n '/^\[/,$p' | jq -r --arg r "$repo" '.[] | select(.name == $r) | .tags[]')" ||
    { warn "could not read the registry listing"; return 1; }

  local wanted=()
  for sha in $commits; do
    if grep -qxF "$sha" <<< "$tags"; then wanted+=("$sha"); fi
  done
  log "recent: ${#wanted[@]} of the last $recent first-parent commits of $ref have an image"
  [ "${#wanted[@]}" -gt 0 ] || return 0

  creds="$("${wrangler[@]}" containers registries credentials "$registry" --pull --expiration-minutes 5 --json)" ||
    { warn "could not get registry pull credentials"; return 1; }
  user="$(printf '%s' "$creds" | jq -r '.username // empty')"
  pass="$(printf '%s' "$creds" | jq -r '.password // empty')" # pipes, not here-strings: no temp file
  unset creds
  [ -n "$pass" ] && [ -n "$user" ] || { warn "the registry credentials have no username or password"; return 1; }
  [ -z "${GITHUB_ACTIONS:-}" ] || echo "::add-mask::$pass" >&2
  dcfg="$(mktemp -d)"
  # shellcheck disable=SC2064 # expand now: the directory is local
  trap "rm -rf '$dcfg'" EXIT
  if ! printf '%s' "$pass" | DOCKER_CONFIG="$dcfg" "${crane[@]}" auth login "$registry" -u "$user" --password-stdin >/dev/null 2>&1; then
    unset pass
    rm -rf "$dcfg"
    warn "crane auth login $registry failed"
    return 1
  fi
  unset pass
  for sha in "${wanted[@]}"; do
    if digest="$(DOCKER_CONFIG="$dcfg" "${crane[@]}" digest "$registry/$CLOUDFLARE_ACCOUNT_ID/$repo:$sha" 2>/dev/null)" &&
      [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]]; then
      echo "$sha $digest"
    else
      warn "no digest for $repo:$sha; skipped"
    fi
  done
  rm -rf "$dcfg"
}

: "${CLOUDFLARE_ACCOUNT_ID:?CLOUDFLARE_ACCOUNT_ID is required}"
if pairs="$(recent_digests)"; then
  while read -r sha digest; do
    [ -n "$sha" ] || continue
    log "  $repo:${sha:0:12} -> $digest"
    add "$digest"
  done <<< "$pairs"
else
  warn "the registry could not be read; deploying with the ${#out[@]} pinned digest(s) and the image workspace only"
fi

if [ "${#out[@]}" -gt "$max" ]; then
  warn "${#out[@]} image digests, keeping the first $max (pinned first)"
  out=("${out[@]:0:$max}")
fi
log "total: ${#out[@]} digest(s)"
[ "${#out[@]}" -eq 0 ] || printf '%s\n' "${out[@]}"
