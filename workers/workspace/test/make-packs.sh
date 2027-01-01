#!/usr/bin/env bash
# Writes test/fixtures-packs.ts (M4-014d): real git receive-pack bodies for the credential check.
# clean: .gitignore, .github and .claude/settings.json; leak: a file with a made-up Claude token;
# env: a .env file; thin: the token inserted by a REF_DELTA; ofs: by an OFS_DELTA; nested: a .netrc
# four new folders deep; renamed: src moved into new folders, with a .env.local added there (Jan 1).
set -euo pipefail
out="$(cd "$(dirname "$0")" && pwd)/fixtures-packs.ts"
d=$(mktemp -d); trap 'rm -rf "$d"' EXIT
cd "$d" && git init -q r && cd r && git config user.email t@t && git config user.name t
mk() { git add -A && git commit -qm "$1" && git rev-parse HEAD; }
printf 'node_modules\n' > .gitignore; mkdir -p .github/workflows src
printf 'on: push\n' > .github/workflows/ci.yml; seq 1 400 | sed 's/^/line /' > src/big.txt; printf 'hello\n' > README.md
mk base >/dev/null
printf 'more\n' >> README.md; mkdir -p .claude; printf '{}' > .claude/settings.json
c1=$(mk clean)
token="sk-""ant-oat01-""$(printf 'FAKE%.0s' $(seq 1 12))"
printf 'key=%s\n' "$token" > src/leak.txt; c2=$(mk leak)
git reset -q --hard "$c1"; printf 'DB=x\n' > .env; c3=$(mk env)
git reset -q --hard "$c1"; sed -i "200s/.*/token $token/" src/big.txt; c4=$(mk delta)
git reset -q --hard "$c1"; mkdir -p a/b/c/d; printf 'machine x\n' > a/b/c/d/.netrc; c5=$(mk nested)
git reset -q --hard "$c1"; mkdir -p moved/deep; git mv src moved/deep/src; printf 'DB=x\n' > moved/deep/src/.env.local; c6=$(mk renamed)
z=0000000000000000000000000000000000000000
body() { local old=$1 new=$2 args=$3; shift 3
  local line="$old $new refs/heads/x\0 report-status side-band-64k\n"
  printf '%04x' $(( $(printf "$line" | wc -c) + 4 )); printf "$line"; printf '0000'
  # shellcheck disable=SC2086
  printf '%s\n' "$@" | git pack-objects --stdout --revs $args -q; }
{
  echo "// Real git receive-pack bodies (pkt-line commands + pack) made by test/make-packs.sh"
  echo "// with a made-up Claude token; base64, so no key-shaped literal is in the source."
  for spec in "CLEAN $z $c1 - $c1" "LEAK $c1 $c2 - $c2 ^$c1" "ENV $c1 $c3 - $c3 ^$c1" \
              "THIN $c1 $c4 --thin $c4 ^$c1" "OFS $z $c4 --delta-base-offset $c4" \
              "NESTED $c1 $c5 - $c5 ^$c1" "RENAMED $c1 $c6 - $c6 ^$c1"; do
    # shellcheck disable=SC2086
    set -- $spec; name=$1 old=$2 new=$3 args=$4; shift 4; [ "$args" = - ] && args=""
    echo "export const $name = \"$(body "$old" "$new" "$args" "$@" | base64 -w0)\";"
  done
} > "$out"
