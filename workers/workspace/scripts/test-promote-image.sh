#!/usr/bin/env bash
# Tests promote-image.sh without Cloudflare: a fake wrangler whose D1 is a SQLite database with
# every hub migration applied, so the SQL the script sends runs for real. Needs python3 and jq.
# Exit 0 on pass.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../.." && pwd)"
script="$here/promote-image.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
fail=0
check() { if [ "$2" == "$3" ]; then echo "ok   $1"; else echo "FAIL $1"; echo "  expected: $2"; echo "  actual:   $3"; fail=1; fi; }
command -v python3 >/dev/null || { echo "skip: no python3"; exit 0; }

OLD=2026.12.24-01045439d779
NEW=2026.12.25-218e59b8b621
D0="sha256:$(printf '%064d' 0)"; D1="sha256:$(printf '%064d' 1)"
db="$tmp/hub.sqlite"
python3 -I - "$root/crates/hub/migrations" "$db" "$OLD" "$NEW" "$D0" "$D1" <<'PY'
import os, sqlite3, sys
migrations, path, old, new, d0, d1 = sys.argv[1:7]
conn = sqlite3.connect(path)
for name in sorted(os.listdir(migrations)):
    if name.endswith(".sql"):
        with open(os.path.join(migrations, name)) as f:
            conn.executescript(f.read())
conn.execute("INSERT INTO orgs (id, slug, name) VALUES ('org_a', 'a', 'A'), ('org_b', 'b', 'B')")
for org in ("org_a", "org_b"):
    conn.execute("INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default, created_at) VALUES (?, ?, ?, 'k', 1, '2026-12-24T19:19:03Z')", (org, old, d0))
    conn.execute("INSERT INTO image_versions (org_id, tag, digest, sbom_r2_key, is_default, created_at) VALUES (?, ?, ?, 'k', 0, '2026-12-25T07:14:00Z')", (org, new, d1))
conn.commit()
PY
cat > "$tmp/sql.py" <<'PY'
import json, sqlite3, sys
conn = sqlite3.connect(sys.argv[1])
sql = sys.argv[2]
if sys.argv[3] == "json":
    cur = conn.execute(sql)
    rows = [dict(zip([c[0] for c in cur.description], r)) for r in cur.fetchall()]
    print("wrangler banner")
    print(json.dumps([{"results": rows}]))
else:
    conn.executescript(sql)
    conn.commit()
PY
touch "$tmp/wrangler.toml"
cat > "$tmp/wrangler" <<EOF
#!/usr/bin/env bash
case "\$*" in
  "d1 execute DB --remote --env production --config $tmp/wrangler.toml --json --command "*)
    all="\$*"; python3 -I "$tmp/sql.py" "$db" "\${all#*--command }" json ;;
  "d1 execute DB --remote --env production --config $tmp/wrangler.toml --command "*)
    all="\$*"; python3 -I "$tmp/sql.py" "$db" "\${all#*--command }" exec ;;
  *) echo "unexpected wrangler \$*" >&2; exit 2 ;;
esac
EOF
chmod +x "$tmp/wrangler"
run() { : > "$tmp/out"; (HUB_WRANGLER_CONFIG="$tmp/wrangler.toml" WRANGLER="$tmp/wrangler" GITHUB_OUTPUT="$tmp/out" "$script" "$@" >/dev/null 2>"$tmp/err"); }
q() { python3 -I -c 'import sqlite3,sys; print("\n".join("|".join(map(str,r)) for r in sqlite3.connect(sys.argv[1]).execute(sys.argv[2])))' "$db" "$1"; }

DEPLOYED_BY=2026-12-25T07:00:00Z run pick
check "a version registered after the deploy began waits for the next deploy" "" "$(cat "$tmp/out")"
code=0; DEPLOYED_BY="x'; --" run pick || code=$?
check "a malformed deploy time never reaches SQL" "1" "$code"
DEPLOYED_BY=2026-12-25T07:20:00Z run pick
check "picks the newest, to be checked" "tag=$NEW
digest=$D1
check=true" "$(cat "$tmp/out")"

TAG="$NEW" run failed
run pick
check "a newest that failed its check is not picked again" "" "$(cat "$tmp/out")"
WANT="$NEW" run pick
check "a hand run naming it picks it anyway" "tag=$NEW" "$(head -1 "$tmp/out")"

TAG="$NEW" run promote
check "every org has the new default and only it" "org_a|$NEW
org_b|$NEW" "$(q "SELECT org_id, tag FROM image_versions WHERE is_default = 1 ORDER BY org_id")"
check "an image.default audit row per org" "2" "$(q "SELECT count(*) FROM audit_log WHERE action = 'image.default' AND target_id = '$NEW'")"
run pick
check "nothing to do once it is the default" "" "$(cat "$tmp/out")"

WANT="$OLD" CHECK=false run pick
check "the way back: a named earlier version, unchecked" "tag=$OLD
digest=$D0
check=false" "$(cat "$tmp/out")"
TAG="$OLD" run promote
check "the earlier version is the default again" "org_a|$OLD
org_b|$OLD" "$(q "SELECT org_id, tag FROM image_versions WHERE is_default = 1 ORDER BY org_id")"

code=0; TAG="x'; DROP TABLE orgs; --" run promote || code=$?
check "a tag of another shape never reaches SQL" "1" "$code"
code=0; WANT="2026.12.31-ffffffffffff" run pick || code=$?
check "a named version that does not exist fails" "1" "$code"
exit "$fail"
