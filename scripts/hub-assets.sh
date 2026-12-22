#!/usr/bin/env bash
# M7-009b7: assemble the hub's static assets in crates/hub/.assets (wrangler.toml [assets]): the nsh
# app (ui/, `nsh package --target web`, nsh.json `web.base` "/") at /, and its service worker
# (ui/sw.js) at /sw.js. wrangler's [build] command runs this, so `wrangler dev` and `wrangler deploy`
# both get it.
#
# Without nsh (the Rust CI jobs, a machine without it) / is a placeholder page saying so.
# SM_REQUIRE_UI=1 (the deploy workflow) makes a missing nsh, or a failed package, an error.
# NSH names the nsh binary (default: nsh on PATH). Local only: builds files, deploys nothing.
set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
cd "$REPO"
NSH=${NSH:-nsh}

rm -rf -- crates/hub/.assets crates/hub/.assets.tmp
mkdir -p crates/hub/.assets.tmp

placeholder() {
  cat > crates/hub/.assets.tmp/index.html <<'HTML'
<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Laelaps</title></head>
<body><p>This hub was built without the app (nsh was not installed). The API is at /v1.</p></body></html>
HTML
}

if command -v "$NSH" >/dev/null 2>&1; then
  out=$(mktemp -d)
  # nsh writes the site into a folder named after the app under -o ("site/Laelaps/").
  if "$NSH" package --target web ui -o "$out/site" >"$out/log" 2>&1 \
    && index=$(find "$out/site" -maxdepth 2 -name index.html -print -quit) && [[ -n $index ]]; then
    cp -R "$(dirname "$index")/." crates/hub/.assets.tmp/
    # The mark's icons, scaled nearest-neighbour (standard §7), over those nsh resampled from
    # nsh.json `icon`, and the maskable ones in the manifest.
    python3 ui/icons/gen-mark.py --site crates/hub/.assets.tmp
    echo "hub-assets: the app is at / ($(find crates/hub/.assets.tmp -type f | wc -l) files)"
  else
    cat "$out/log" >&2
    [[ ${SM_REQUIRE_UI:-0} == 1 ]] && { echo "FAIL: nsh package --target web failed" >&2; exit 1; }
    echo "hub-assets: nsh package failed; / is a placeholder" >&2
    placeholder
  fi
  rm -rf -- "$out"
else
  [[ ${SM_REQUIRE_UI:-0} == 1 ]] && { echo "FAIL: nsh is not installed (SM_REQUIRE_UI=1)" >&2; exit 1; }
  echo "hub-assets: nsh not found; / is a placeholder"
  placeholder
fi

# The service worker must be at the root to control the whole origin (scope /).
[[ -e crates/hub/.assets.tmp/sw.js ]] && { echo "FAIL: the packaged app has its own sw.js" >&2; exit 1; }
cp ui/sw.js crates/hub/.assets.tmp/sw.js

# The UI profile's JSON Schemas (docs/ux/standard.md §11, client-api.md §5.17) at
# /v1/ui/schema/<file>.json: static files (wrangler.toml run_worker_first excludes that path), so
# the Worker does not carry them.
[[ -e crates/hub/.assets.tmp/v1 ]] && { echo "FAIL: the packaged app has its own v1/" >&2; exit 1; }
mkdir -p crates/hub/.assets.tmp/v1/ui/schema
cp ui/schema/*.json crates/hub/.assets.tmp/v1/ui/schema/

mv crates/hub/.assets.tmp crates/hub/.assets
