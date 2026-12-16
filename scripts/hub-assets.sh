#!/usr/bin/env bash
# M7-009a: assemble the hub's static assets in crates/hub/.assets (wrangler.toml [assets]):
#   /       the mobile web page (web/), until M7-009b moves the app there
#   /app/   the nsh app (ui/), `nsh package --target web` with `web.base` "/app/"
# wrangler's [build] command runs this, so `wrangler dev` and `wrangler deploy` both get it.
#
# Without nsh (the Rust CI jobs, a machine without it) /app/ is a placeholder page saying so.
# SM_REQUIRE_UI=1 (the deploy workflow) makes a missing nsh, or a failed package, an error.
# NSH names the nsh binary (default: nsh on PATH). Local only: builds files, deploys nothing.
set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
cd "$REPO"
NSH=${NSH:-nsh}

rm -rf -- crates/hub/.assets crates/hub/.assets.tmp
mkdir -p crates/hub/.assets.tmp/app
cp -R web/index.html web/styles.css web/src web/sw.js web/manifest.webmanifest web/icons crates/hub/.assets.tmp/

placeholder() {
  cat > crates/hub/.assets.tmp/app/index.html <<'HTML'
<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Sprite Machine</title></head>
<body><p>This hub was built without the app (nsh was not installed). The web page is at <a href="/">/</a>.</p></body></html>
HTML
}

if command -v "$NSH" >/dev/null 2>&1; then
  out=$(mktemp -d)
  # nsh writes the site into a folder named after the app under -o ("site/Sprite Machine/").
  if "$NSH" package --target web ui -o "$out/site" >"$out/log" 2>&1 \
    && index=$(find "$out/site" -maxdepth 2 -name index.html -print -quit) && [[ -n $index ]]; then
    cp -R "$(dirname "$index")/." crates/hub/.assets.tmp/app/
    echo "hub-assets: the app is at /app/ ($(find crates/hub/.assets.tmp/app -type f | wc -l) files)"
  else
    cat "$out/log" >&2
    [[ ${SM_REQUIRE_UI:-0} == 1 ]] && { echo "FAIL: nsh package --target web failed" >&2; exit 1; }
    echo "hub-assets: nsh package failed; /app/ is a placeholder" >&2
    placeholder
  fi
  rm -rf -- "$out"
else
  [[ ${SM_REQUIRE_UI:-0} == 1 ]] && { echo "FAIL: nsh is not installed (SM_REQUIRE_UI=1)" >&2; exit 1; }
  echo "hub-assets: nsh not found; /app/ is a placeholder"
  placeholder
fi

mv crates/hub/.assets.tmp crates/hub/.assets
