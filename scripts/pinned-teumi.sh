#!/usr/bin/env bash
# CTX-004: puts the Teumi release that images/workspace/Dockerfile pins into <dir>, checked against
# the pinned sha256, for the live check of it (crates/hub/tests/context_teumi.rs). Linux x86_64.
#   bash scripts/pinned-teumi.sh <dir>
set -euo pipefail
dir=${1:?usage: scripts/pinned-teumi.sh <dir>}
dockerfile=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)/images/workspace/Dockerfile
arg() { sed -n "s/^ARG $1=//p" "$dockerfile" | head -n 1; }
version=$(arg TEUMI_VERSION)
sha256=$(arg TEUMI_SHA256)
[[ -n $version && -n $sha256 ]] || { echo "FAIL: no Teumi pin in $dockerfile" >&2; exit 1; }
mkdir -p "$dir"
curl -fsSL --retry 3 -o "$dir/teumi.tar.gz" \
  "https://github.com/howlerops/teumi/releases/download/v${version}/teumi-x86_64-unknown-linux-gnu.tar.gz"
echo "${sha256}  $dir/teumi.tar.gz" | sha256sum -c -
tar -xzf "$dir/teumi.tar.gz" -C "$dir" teumi
rm "$dir/teumi.tar.gz"
