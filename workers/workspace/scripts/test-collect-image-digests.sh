#!/usr/bin/env bash
# Tests collect-image-digests.sh without Cloudflare: a temporary git repository, a fake wrangler
# (registry listing and credentials) and a fake crane (digests). Run from anywhere; exit 0 on pass.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
collect="$here/collect-image-digests.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0

hex() { printf '%064d' "$1"; } # a fake 64-digit digest body
check() { # name expected actual
  if [ "$2" == "$3" ]; then echo "ok   $1"; else
    echo "FAIL $1"; echo "  expected: $(echo "$2" | tr '\n' ' ')"; echo "  actual:   $(echo "$3" | tr '\n' ' ')"; fail=1
  fi
}

# A repository with a merge, so first-parent matters: c1..c5 on main, side commit s1 merged as c4.
git init -q -b main "$tmp/repo"
g() { git -C "$tmp/repo" -c user.name=t -c user.email=t@t -c commit.gpgsign=false "$@"; }
for i in 1 2 3; do g commit -q --allow-empty -m "c$i"; done
g checkout -q -b side
g commit -q --allow-empty -m s1
g checkout -q main
g merge -q --no-ff -m c4 side
g commit -q --allow-empty -m c5
# shellcheck disable=SC2207 # 40-hex shas, no spaces
main_shas=($(g rev-list --first-parent main)) # c5 c4 c3 c2 c1
side_sha="$(g rev-parse side)"

# The fake registry: images for c5, c3, c1 and the side commit; c3's digest cannot be read.
cat > "$tmp/wrangler" <<EOF
#!/usr/bin/env bash
case "\$*" in
  *"images list --json"*)
    [ -z "\${FAKE_LIST_FAIL:-}" ] || exit 1
    echo '[{"name":"sm-workspace","tags":["${main_shas[0]}","${main_shas[2]}","${main_shas[4]}","$side_sha","latest"]},{"name":"other","tags":["${main_shas[1]}"]}]' ;;
  *"registries credentials registry.cloudflare.com --pull --expiration-minutes 5 --json"*)
    echo '{"account_id":"acct","registry_host":"registry.cloudflare.com","username":"v1","password":"s3cret"}' ;;
  *) echo "unexpected wrangler \$*" >&2; exit 2 ;;
esac
EOF
cat > "$tmp/crane" <<EOF
#!/usr/bin/env bash
case "\$1" in
  auth) [ "\$(cat)" = s3cret ] && [ -n "\$DOCKER_CONFIG" ] && touch "\$DOCKER_CONFIG/config.json" ;;
  digest)
    [ -f "\$DOCKER_CONFIG/config.json" ] || { echo "not logged in" >&2; exit 1; }
    case "\$2" in
      registry.cloudflare.com/acct/sm-workspace:${main_shas[0]}) echo "sha256:$(hex 5)" ;;
      registry.cloudflare.com/acct/sm-workspace:${main_shas[4]}) echo "sha256:$(hex 1)" ;;
      *) echo "MANIFEST_UNKNOWN" >&2; exit 1 ;;
    esac ;;
  *) exit 2 ;;
esac
EOF
chmod +x "$tmp/wrangler" "$tmp/crane"

run() { (cd "$tmp/repo" && GITHUB_ACTIONS=true CLOUDFLARE_ACCOUNT_ID=acct WRANGLER="$tmp/wrangler" CRANE="$tmp/crane" "$collect" "$@" 2> "$tmp/stderr"); }

pinned="sha256:$(hex 9)"
check "recent images, newest first, pinned first, deduped, c3 skipped" \
  "$(printf '%s\n' "$pinned" "sha256:$(hex 5)" "sha256:$(hex 1)")" \
  "$(run main "$pinned" "sha256:$(hex 5)")"
check "the password is masked" "1" "$(grep -cxF '::add-mask::s3cret' "$tmp/stderr")"
check "and appears nowhere else" "" "$(grep -F s3cret "$tmp/stderr" | grep -vxF '::add-mask::s3cret' || true)"
check "c3 warned" "1" "$(grep -c "no digest for sm-workspace:${main_shas[2]}" "$tmp/stderr")"
check "first parent only: c5, c3, c1 (not the merged side commit)" "1" "$(grep -c "recent: 3 of the last 10" "$tmp/stderr")"

check "RECENT_IMAGE_COMMITS=2 sees c5 only (c4 has no image)" "sha256:$(hex 5)" \
  "$(RECENT_IMAGE_COMMITS=2 run)"

check "MAX_IMAGE_DIGESTS=2 keeps the pinned ones first" \
  "$(printf '%s\n' "$pinned" "sha256:$(hex 8)")" \
  "$(MAX_IMAGE_DIGESTS=2 run "$pinned" "sha256:$(hex 8)")"

check "registry failure: pinned only, still exit 0" "$pinned" "$(FAKE_LIST_FAIL=1 run "$pinned")"
check "registry failure warned" "1" "$(grep -c "could not be read" "$tmp/stderr")"

check "nothing at all: empty output" "" "$(FAKE_LIST_FAIL=1 run)"

if run main not-a-digest >/dev/null 2>&1; then echo "FAIL a bad pinned digest is refused"; fail=1; else echo "ok   a bad pinned digest is refused"; fi

if [ "$fail" -ne 0 ]; then echo "FAILED"; exit 1; fi
echo "PASS"
