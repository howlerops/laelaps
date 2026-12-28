#!/usr/bin/env bash
# promote-image.yml's steps (M4-001f), against the hub's D1 with wrangler:
#
#   promote-image.sh pick      # WANT (a tag, or empty for the newest), CHECK (true|false),
#                              # DEPLOYED_BY (ISO time: only versions registered before it):
#                              # writes tag, digest and check to $GITHUB_OUTPUT, or nothing
#   promote-image.sh promote   # TAG: every org's default, with an image.default audit row
#   promote-image.sh failed    # TAG: an image.check_failed audit row, default unchanged
#
# `wrangler d1 execute` takes no bind parameters, so a tag goes into SQL only after it matches
# YYYY.MM.DD-<12 hex>. $WRANGLER, $HUB_WRANGLER_CONFIG and $HUB_ENV as in register-image-ci.sh;
# scripts/test-promote-image.sh uses a fake wrangler.
set -euo pipefail

hub_config="${HUB_WRANGLER_CONFIG:-../../crates/hub/wrangler.toml}"
hub_env="${HUB_ENV:-production}"
read -r -a wrangler <<< "${WRANGLER:-npx --no-install wrangler}"
out="${GITHUB_OUTPUT:-/dev/stdout}"

fail() { echo "promote-image: $*" >&2; exit 1; }
tag_ok() { [[ "$1" =~ ^[0-9]{4}\.[0-9]{2}\.[0-9]{2}-[0-9a-f]{12}$ ]]; }
query() { # query <sql>: the first result set's rows as JSON
  "${wrangler[@]}" d1 execute DB --remote --env "$hub_env" --config "$hub_config" --json --command "$1" |
    sed -n '/^\[/,$p' | jq -c '.[0].results'
}
execute() {
  "${wrangler[@]}" d1 execute DB --remote --env "$hub_env" --config "$hub_config" --command "$1" >/dev/null
}

case "${1:-}" in
  pick)
    want="${WANT:-}"
    if [ -n "$want" ]; then
      tag_ok "$want" || fail "tag must be YYYY.MM.DD-<12 hex>"
      rows=$(query "SELECT tag, digest FROM image_versions WHERE tag = '$want' LIMIT 1")
    else
      before="${DEPLOYED_BY:-}"
      where=""
      if [ -n "$before" ]; then
        [[ "$before" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(\.[0-9]+)?Z$ ]] ||
          fail "DEPLOYED_BY must be an ISO UTC time"
        where="WHERE created_at <= '$before' "
      fi
      rows=$(query "SELECT tag, digest FROM image_versions ${where}ORDER BY created_at DESC, tag DESC LIMIT 1")
    fi
    tag=$(printf '%s' "$rows" | jq -r '.[0].tag // empty')
    digest=$(printf '%s' "$rows" | jq -r '.[0].digest // empty')
    [ -n "$tag" ] || { [ -z "$want" ] || fail "no version $want"; echo "no image versions"; exit 0; }
    tag_ok "$tag" || fail "the hub has a tag of another shape: $tag"
    [[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || fail "$tag has no sha256 digest"
    # Every org already has it as the default: nothing to do.
    left=$(query "SELECT count(*) AS n FROM orgs o WHERE NOT EXISTS (SELECT 1 FROM image_versions v \
WHERE v.org_id = o.id AND v.tag = '$tag' AND v.is_default = 1)" | jq -r '.[0].n')
    if [ "$left" = 0 ]; then echo "$tag is already the default"; exit 0; fi
    # The newest failed its check before: wait for a newer one (or a hand run naming it).
    if [ -z "$want" ]; then
      failed=$(query "SELECT count(*) AS n FROM audit_log WHERE action = 'image.check_failed' AND target_id = '$tag'" |
        jq -r '.[0].n')
      if [ "$failed" != 0 ]; then echo "$tag failed its check before; the default stays"; exit 0; fi
    fi
    check="${CHECK:-true}"
    [[ "$check" == true || "$check" == false ]] || fail "CHECK must be true or false"
    { echo "tag=$tag"; echo "digest=$digest"; echo "check=$check"; } >> "$out"
    echo "picked $tag ($digest), check=$check"
    ;;
  promote)
    tag="${TAG:-}"
    tag_ok "$tag" || fail "TAG must be YYYY.MM.DD-<12 hex>"
    # Per org: the audit row, then one UPDATE, so no org has two defaults or none in between.
    execute "INSERT INTO audit_log (id, org_id, action, target_kind, target_id, detail_json) \
SELECT 'aud_' || lower(hex(randomblob(16))), v.org_id, 'image.default', 'image', '$tag', \
json_object('by', 'promote-image') FROM image_versions v WHERE v.tag = '$tag' AND v.is_default = 0; \
UPDATE image_versions SET is_default = CASE WHEN tag = '$tag' THEN 1 ELSE 0 END \
WHERE org_id IN (SELECT org_id FROM image_versions WHERE tag = '$tag');" ||
      fail "the UPDATE failed"
    now=$(query "SELECT count(*) AS n FROM image_versions WHERE tag = '$tag' AND is_default = 1" | jq -r '.[0].n')
    [ "$now" -ge 1 ] || fail "$tag is not the default after the UPDATE"
    echo "$tag is now the default for $now org(s)"
    ;;
  failed)
    tag="${TAG:-}"
    tag_ok "$tag" || fail "TAG must be YYYY.MM.DD-<12 hex>"
    execute "INSERT INTO audit_log (id, org_id, action, target_kind, target_id, detail_json) \
SELECT 'aud_' || lower(hex(randomblob(16))), v.org_id, 'image.check_failed', 'image', '$tag', \
json_object('by', 'promote-image') FROM image_versions v WHERE v.tag = '$tag';" ||
      fail "could not record the failed check"
    echo "recorded that $tag failed its check"
    ;;
  *) echo "usage: promote-image.sh pick|promote|failed" >&2; exit 2 ;;
esac
