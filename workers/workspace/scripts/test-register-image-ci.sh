#!/usr/bin/env bash
# Tests register-image-ci.sh without Cloudflare: a fake wrangler (registry credentials, R2 and
# D1) and a fake crane (the digest). With python3, the fake D1 is a SQLite database with every
# hub migration applied, so the SQL the script sends is run for real. Run from anywhere; exit 0
# on pass.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
register="$here/register-image-ci.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0
check() { # name expected actual
  if [ "$2" == "$3" ]; then echo "ok   $1"; else
    echo "FAIL $1"; echo "  expected: $2"; echo "  actual:   $3"; fail=1
  fi
}

SHA="0123456789abcdef0123456789abcdef01234567"
DIGEST="sha256:$(printf '%064d' 7)"
OTHER="sha256:$(printf '%064d' 8)"
echo '{"spdxVersion":"SPDX-2.3","name":"x","packages":[]}' > "$tmp/sbom.spdx.json"
touch "$tmp/wrangler.toml"

# The fake D1: the hub's schema with two orgs, one of which already has a default version.
db="$tmp/hub.sqlite"
have_db=0
if command -v python3 >/dev/null; then
  python3 -I - "$root/crates/hub/migrations" "$db" <<'PY'
import os, sqlite3, sys
migrations, path = sys.argv[1], sys.argv[2]
conn = sqlite3.connect(path)
for name in sorted(os.listdir(migrations)):
    if name.endswith(".sql"):
        with open(os.path.join(migrations, name)) as f:
            conn.executescript(f.read())
conn.executescript("""
INSERT INTO orgs (id, slug, name) VALUES ('org_a', 'a', 'A'), ('org_b', 'b', 'B');
INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default)
  VALUES ('org_a', '2026.12.01-aaaaaaaaaaaa', 'sha256:%s', 'sboms/old.spdx.json', 1);
""" % ("0" * 64))
conn.commit()
PY
  have_db=1
fi

cat > "$tmp/sql.py" <<'PY'
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
sql = sys.argv[2]
if sys.argv[3] == "json":
    rows = [dict(zip([c[0] for c in cur.description], r)) for cur in [conn.execute(sql)] for r in cur.fetchall()]
    print(json.dumps([{"results": rows}]))
else:
    conn.executescript(sql)
    conn.commit()
PY

cat > "$tmp/wrangler" <<EOF
#!/usr/bin/env bash
echo "\$*" >> "$tmp/calls"
case "\$*" in
  *"registries credentials registry.cloudflare.com --pull --expiration-minutes 5 --json"*)
    [ -z "\${FAKE_CREDS_FAIL:-}" ] || exit 1
    echo '{"account_id":"acct","username":"v1","password":"s3cret"}' ;;
  "r2 object put sm-workspace-backups/sboms/"*" --remote --file "*" --content-type application/spdx+json")
    [ -z "\${FAKE_R2_FAIL:-}" ] || exit 1 ;;
  "d1 execute DB --remote --env production --config $tmp/wrangler.toml --command "*)
    all="\$*"; sql="\${all#*--command }"
    printf '%s\n' "\$sql" > "$tmp/sql"
    [ "$have_db" = 0 ] || python3 -I "$tmp/sql.py" "$db" "\$sql" exec ;;
  "d1 execute DB --remote --env production --config $tmp/wrangler.toml --json --command "*)
    all="\$*"; sql="\${all#*--command }"
    if [ "$have_db" = 1 ]; then python3 -I "$tmp/sql.py" "$db" "\$sql" json; else echo '[{"results":[]}]'; fi ;;
  *) echo "unexpected wrangler \$*" >&2; exit 2 ;;
esac
EOF
cat > "$tmp/crane" <<EOF
#!/usr/bin/env bash
case "\$1" in
  auth) [ "\$(cat)" = s3cret ] && [ -n "\$DOCKER_CONFIG" ] && touch "\$DOCKER_CONFIG/config.json" ;;
  digest)
    [ -f "\$DOCKER_CONFIG/config.json" ] || { echo "not logged in" >&2; exit 1; }
    [ "\$2" = "registry.cloudflare.com/acct/sm-workspace:$SHA" ] || { echo MANIFEST_UNKNOWN >&2; exit 1; }
    echo "\${FAKE_DIGEST:-$DIGEST}" ;;
  *) exit 2 ;;
esac
EOF
chmod +x "$tmp/wrangler" "$tmp/crane"

run() {
  : > "$tmp/calls"
  (GITHUB_ACTIONS=true CLOUDFLARE_ACCOUNT_ID=acct IMAGE_DATE="${IMAGE_DATE:-2026.12.24}" HUB_WRANGLER_CONFIG="$tmp/wrangler.toml" \
    WRANGLER="$tmp/wrangler" CRANE="$tmp/crane" "$register" "$@" > "$tmp/stdout" 2> "$tmp/stderr")
}
q() { python3 -I -c 'import sqlite3,sys; print("\n".join("|".join(map(str,r)) for r in sqlite3.connect(sys.argv[1]).execute(sys.argv[2])))' "$db" "$1"; }

# The happy path.
code=0
run "$SHA" "$tmp/sbom.spdx.json" || code=$?
check "registers: exit 0" "0" "$code"
check "the tag and the next step" "registered 2026.12.24-0123456789ab for every org (not the default: make it so in Settings, Workspace image)" "$(cat "$tmp/stdout")"
check "the SBOM goes to the key register-image.sh uses" "1" "$(grep -c "^r2 object put sm-workspace-backups/sboms/2026.12.24-0123456789ab.spdx.json --remote --file $tmp/sbom.spdx.json" "$tmp/calls")"
check "the password is masked" "1" "$(grep -c '::add-mask::s3cret' "$tmp/stderr")"
check "the password is never printed otherwise" "1" "$(cat "$tmp/stdout" "$tmp/stderr" | grep -c s3cret)"
check "the SQL never touches is_default" "0" "$(grep -c is_default "$tmp/sql" || true)"
check "the SQL names the checked digest" "1" "$(grep -c "'$DIGEST'" "$tmp/sql")"
if [ "$have_db" = 1 ]; then
  check "every org has the version, not as its default" \
    "org_a|$DIGEST|sboms/2026.12.24-0123456789ab.spdx.json|0
org_b|$DIGEST|sboms/2026.12.24-0123456789ab.spdx.json|0" \
    "$(q "SELECT org_id, digest, sbom_r2_key, is_default FROM image_versions WHERE tag = '2026.12.24-0123456789ab' ORDER BY org_id")"
  check "the old default stays the default" "2026.12.01-aaaaaaaaaaaa" "$(q "SELECT tag FROM image_versions WHERE is_default = 1")"
  check "one audit row per org" "org_a|image.register|2026.12.24-0123456789ab
org_b|image.register|2026.12.24-0123456789ab" "$(q "SELECT org_id, action, target_id FROM audit_log ORDER BY org_id")"
  # Again with the same digest: nothing new.
  code=0
  run "$SHA" "$tmp/sbom.spdx.json" || code=$?
  check "again: exit 0" "0" "$code"
  check "again: no second row or audit" "2|2" "$(q "SELECT (SELECT COUNT(*) FROM image_versions WHERE tag = '2026.12.24-0123456789ab'), (SELECT COUNT(*) FROM audit_log)")"
  # A rebuilt image under the same tag: the version keeps its first digest, and the run says so.
  code=0
  FAKE_DIGEST="$OTHER" run "$SHA" "$tmp/sbom.spdx.json" || code=$?
  check "another digest for a registered tag: exit 3" "3" "$code"
  check "and it keeps the first" "$DIGEST" "$(q "SELECT DISTINCT digest FROM image_versions WHERE tag = '2026.12.24-0123456789ab'")"
else
  echo "skip the SQL run (no python3)"
fi

# Refusals before anything is sent.
for bad in "abc" "0123456789ABCDEF0123456789abcdef01234567" "$SHA; DROP TABLE orgs"; do
  code=0
  run "$bad" "$tmp/sbom.spdx.json" || code=$?
  check "a bad sha is refused ($bad)" "1|0" "$code|$(wc -l < "$tmp/calls" | tr -d ' ')"
done
code=0
FAKE_DIGEST="sha256:x'; DELETE FROM orgs; --" run "$SHA" "$tmp/sbom.spdx.json" || code=$?
check "a digest that is not sha256:<64 hex> stops before R2 and D1" "1|0" "$code|$(grep -c '^r2\|^d1' "$tmp/calls" || true)"
code=0
IMAGE_DATE="2026-12-24'" run "$SHA" "$tmp/sbom.spdx.json" || code=$?
check "a bad date is refused" "1" "$code"
code=0
FAKE_R2_FAIL=1 run "$SHA" "$tmp/sbom.spdx.json" || code=$?
check "an R2 failure stops before D1" "1|0" "$code|$(grep -c '^d1' "$tmp/calls" || true)"
code=0
FAKE_CREDS_FAIL=1 run "$SHA" "$tmp/sbom.spdx.json" || code=$?
check "no registry credentials: exit 1" "1" "$code"
code=0
run "$SHA" "$tmp/missing.json" || code=$?
check "no SBOM: exit 1" "1" "$code"

exit "$fail"
