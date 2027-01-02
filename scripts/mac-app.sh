#!/usr/bin/env bash
# APPS-003: the Mac app. Builds the `laelaps` program for this Mac, puts it where nsh.json's
# `macos.assets` ships it from, and packages the app around it into ui/.nsh/out/Laelaps.app.
#
# SIGN: the code signing identity. "-" (the default) signs for this Mac only; a download other people
# open needs "Developer ID Application: …" and notarizing.
# VERSION, BUILD: the version people see, and a number that grows with each release.
# NSH names the nsh binary (default: nsh on PATH).
set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
cd "$REPO"
NSH=${NSH:-nsh}
SIGN=${SIGN:--}

[[ $(uname -s) == Darwin ]] || { echo "FAIL: the Mac app is built on a Mac" >&2; exit 1; }

cargo build --release --locked -p runner --bin laelaps
mkdir -p ui/mac
cp "${CARGO_TARGET_DIR:-target}/release/laelaps" ui/mac/laelaps
strip -x ui/mac/laelaps

# The id of the Mac app is its own: nsh.json's also names where the web page keeps its sign-in, so it
# stays as it is.
cd ui
"$NSH" package App.tsx --target macos --id dev.howlerops.laelaps --sign "$SIGN" \
  ${VERSION:+--app-version "$VERSION"} ${BUILD:+--build "$BUILD"}
APP=.nsh/out/Laelaps.app
"$APP/Contents/Resources/nsh/assets/mac/laelaps" --version
codesign --verify --deep --strict "$APP"
echo "mac-app: ui/$APP ($(du -sh "$APP" | cut -f1))"
