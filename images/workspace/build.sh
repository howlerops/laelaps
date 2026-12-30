#!/usr/bin/env bash
# Builds the workspace image (M0-008c).
#
#   build.sh --dry-run          Checks every pin and prints the build plan. Needs no docker
#                               daemon and no network; safe on a laptop and in any CI job.
#   build.sh --build <tag>      Runs the real build. CI only (.github/workflows/workspace-image.yml):
#                               it needs bin/sm (the musl runner), docker buildx and syft.
#
# The push to the Cloudflare registry is a separate CI step, so this script never holds a token.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
dockerfile="$here/Dockerfile"
fail() { echo "build.sh: $*" >&2; exit 1; }

arg() { # value of `ARG NAME=value` in the Dockerfile
  sed -n "s/^ARG $1=//p" "$dockerfile" | head -n1
}

check_pins() {
  [[ -f "$dockerfile" ]] || fail "no Dockerfile"
  local sandbox base
  sandbox="$(arg SANDBOX_IMAGE)"; base="$(arg BASE_IMAGE)"
  [[ "$sandbox" =~ ^docker\.io/cloudflare/sandbox:1\.0\.[0-9]+@sha256:[0-9a-f]{64}$ ]] \
    || fail "SANDBOX_IMAGE must be cloudflare/sandbox:1.0.x pinned by digest, got '$sandbox'"
  [[ "$base" =~ @sha256:[0-9a-f]{64}$ ]] || fail "BASE_IMAGE must be pinned by digest, got '$base'"
  [[ "$(arg BUN_IMAGE)" =~ ^docker\.io/oven/bun:[0-9]+\.[0-9]+\.[0-9]+-debian@sha256:[0-9a-f]{64}$ ]] \
    || fail "BUN_IMAGE must be oven/bun:<x.y.z>-debian pinned by digest, got '$(arg BUN_IMAGE)'"
  [[ "$(arg RUSTUP_INIT_SHA256)" =~ ^[0-9a-f]{64}$ ]] || fail "RUSTUP_INIT_SHA256 is not a sha256"
  [[ "$(arg RUST_VERSION)" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "RUST_VERSION must be an exact version"
  grep -q '^ARG SM_SHA256$' "$dockerfile" || fail "the Dockerfile must take SM_SHA256 with no default"
  [[ "$(arg CLAUDE_CODE_VERSION)" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] \
    || fail "CLAUDE_CODE_VERSION must be an exact version, got '$(arg CLAUDE_CODE_VERSION)'"
  # Anthropic's Claude Code release signing key (code.claude.com/docs/en/setup).
  [[ "$(arg CLAUDE_CODE_KEY_FINGERPRINT)" == "31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE" ]] \
    || fail "CLAUDE_CODE_KEY_FINGERPRINT is not Anthropic's release signing key"
  grep -q 'VALIDSIG' "$dockerfile" || fail "the Dockerfile must check Claude Code's signed manifest"
  [[ "$(arg TEUMI_VERSION)" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] \
    || fail "TEUMI_VERSION must be an exact version, got '$(arg TEUMI_VERSION)'"
  [[ "$(arg TEUMI_SHA256)" =~ ^[0-9a-f]{64}$ ]] || fail "TEUMI_SHA256 is not a sha256"
  grep -q 'TEUMI_SHA256}  ' "$dockerfile" || fail "the Dockerfile must check Teumi's tarball against TEUMI_SHA256"
  [[ "$(arg NSH_VERSION)" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] \
    || fail "NSH_VERSION must be an exact version, got '$(arg NSH_VERSION)'"
  [[ "$(arg NSH_SHA256)" =~ ^[0-9a-f]{64}$ ]] || fail "NSH_SHA256 is not a sha256"
  [[ "$(arg NSH_WEB_SHA256)" =~ ^[0-9a-f]{64}$ ]] || fail "NSH_WEB_SHA256 is not a sha256"
  grep -q 'NSH_SHA256}  ' "$dockerfile" || fail "the Dockerfile must check nsh's tarball against NSH_SHA256"
  grep -q 'NSH_WEB_SHA256}  ' "$dockerfile" || fail "the Dockerfile must check nsh's web runtime against NSH_WEB_SHA256"
  grep -q 'releases/download/v${NSH_VERSION}' "$dockerfile" || fail "nsh must come from its pinned release"
  local pin
  for pin in WASM_BINDGEN WORKER_BUILD ESBUILD; do
    [[ "$(arg ${pin}_VERSION)" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] \
      || fail "${pin}_VERSION must be an exact version, got '$(arg ${pin}_VERSION)'"
    [[ "$(arg ${pin}_SHA256)" =~ ^[0-9a-f]{64}$ ]] || fail "${pin}_SHA256 is not a sha256"
    grep -q "${pin}_SHA256}  " "$dockerfile" || fail "the Dockerfile must check ${pin}_SHA256"
  done
  grep -q 'cargo install --locked' "$dockerfile" || fail "worker-build must build with its own Cargo.lock"
  [[ -f "$here/checks/worker-check/Cargo.lock" ]] || fail "no checks/worker-check/Cargo.lock"
  grep -q "^version = \"$(arg WASM_BINDGEN_VERSION)\"" <(grep -A1 '^name = "wasm-bindgen"$' "$here/checks/worker-check/Cargo.lock") \
    || fail "checks/worker-check must lock wasm-bindgen $(arg WASM_BINDGEN_VERSION), the image's"
  grep -q '"@openai/codex": "[0-9]*\.[0-9]*\.[0-9]*"' "$here/adapters/package.json" \
    || fail "adapters/package.json must pin @openai/codex to an exact version"
  grep -q 'sha256sum -c' "$dockerfile" || fail "the Dockerfile does not check sha256 sums"
  grep -q 'npm ci --ignore-scripts' "$dockerfile" || fail "adapters must install with npm ci --ignore-scripts"
  grep -q 'CMD \["sm", "--host", "sandbox"\]' "$dockerfile" || fail "CMD must be sm --host sandbox"

  # The shim's tag must match the SDK the Workspace DO uses.
  local pkg="$here/../../workers/workspace/package.json" sdk tag
  if [[ -f "$pkg" ]]; then
    sdk="$(sed -n 's/.*"@cloudflare\/sandbox": *"\([^"]*\)".*/\1/p' "$pkg" | head -n1)"
    tag="$(sed -n 's/.*cloudflare\/sandbox:\([0-9.]*\)@.*/\1/p' <<<"$sandbox")"
    [[ "$sdk" == "$tag" ]] || fail "sandbox-shim tag $tag does not match @cloudflare/sandbox $sdk in workers/workspace"
  fi

  [[ -f "$here/adapters/package.json" ]] || fail "no adapters/package.json"
  [[ -f "$here/adapters/package-lock.json" ]] || fail "no adapters/package-lock.json"
  [[ -f "$here/adapters/allow-scripts.txt" ]] || fail "no adapters/allow-scripts.txt"
  bash "$here/check-scripts.sh" "$here/adapters"
}

plan() {
  cat <<EOF
Workspace image build plan
  shim:      $(arg SANDBOX_IMAGE)
  base:      $(arg BASE_IMAGE)
  rust:      $(arg RUST_VERSION) via rustup-init $(arg RUSTUP_VERSION) (sha256 $(arg RUSTUP_INIT_SHA256))
  bun:       $(arg BUN_IMAGE)
  adapters:  npm ci --ignore-scripts from adapters/package-lock.json (claude-agent-acp, codex-acp, omp, codex)
  claude:    Claude Code $(arg CLAUDE_CODE_VERSION) linux-x64, manifest signed by $(arg CLAUDE_CODE_KEY_FINGERPRINT), sha256 from the manifest
  teumi:     Teumi $(arg TEUMI_VERSION) x86_64-unknown-linux-gnu, the teumi binary only (sha256 $(arg TEUMI_SHA256))
  rust apps: wasm-bindgen $(arg WASM_BINDGEN_VERSION), worker-build $(arg WORKER_BUILD_VERSION) (crates.io), esbuild $(arg ESBUILD_VERSION)
  nsh:       nsh $(arg NSH_VERSION) linux-x86_64 (sha256 $(arg NSH_SHA256)) and its web runtime (sha256 $(arg NSH_WEB_SHA256))
  sm:        bin/sm (x86_64-unknown-linux-musl, built in CI, sha256 passed as SM_SHA256)
  users:     runner (owns /home/runner/.sm, 0700), harness (owns /workspace and /home/harness/{.claude,.codex,.omp,.teumi,.config/teumi}, 0700)
  cmd:       sm --host sandbox
  steps:     docker buildx build --platform linux/amd64 --build-arg SM_SHA256=... --load -t <tag>
             syft <tag> -o spdx-json > sbom.spdx.json
             push to the Cloudflare registry (separate CI step)
EOF
}

case "${1:-}" in
  --dry-run)
    check_pins
    plan
    ;;
  --build)
    tag="${2:?usage: build.sh --build <tag>}"
    check_pins
    [[ -x "$here/bin/sm" ]] || fail "bin/sm is missing; CI builds it with cargo build --release --target x86_64-unknown-linux-musl"
    sum="$(sha256sum "$here/bin/sm" | cut -d' ' -f1)"
    docker buildx build --platform linux/amd64 --build-arg "SM_SHA256=$sum" --load -t "$tag" "$here"
    docker run --rm --entrypoint sm "$tag" --version
    docker run --rm --entrypoint id "$tag" runner
    docker run --rm --entrypoint id "$tag" harness
    docker run --rm --entrypoint stat "$tag" -c '%U %a' /home/runner/.sm | grep -qx 'runner 700' \
      || fail "/home/runner/.sm must be owned by runner, mode 700"
    docker run --rm --entrypoint stat "$tag" -c '%U' /workspace | grep -qx harness \
      || fail "/workspace must be owned by harness"
    # As root: the image's default user (runner) cannot enter ~harness (0700), by design.
    docker run --rm --user root --entrypoint stat "$tag" -c '%U %a' /home/harness/.claude | grep -qx 'harness 700' \
      || fail "/home/harness/.claude must be owned by harness, mode 700 (M4-008b)"
    docker run --rm --user harness -e HOME=/tmp -e CLAUDE_CONFIG_DIR=/tmp/c -e DISABLE_AUTOUPDATER=1 \
      --entrypoint claude "$tag" --version
    # The other agents (M4-009a): each runs as harness, and each has its state dir.
    docker run --rm --user harness -e HOME=/tmp -e CODEX_HOME=/tmp/codex --entrypoint codex "$tag" --version
    docker run --rm --user harness -e HOME=/tmp --entrypoint teumi "$tag" --version
    docker run --rm --user harness -e HOME=/tmp --entrypoint omp "$tag" --version
    # nsh (Dec 30): a small web app is made and packaged with no network at all, as in a cloud task.
    docker run --rm --user harness -e HOME=/tmp --network none --entrypoint sh "$tag" -c '
      set -eu
      nsh --version
      cd /tmp && nsh init check-app --template ts
      cd check-app && nsh package --target web
      find . -name index.html | grep -q .
    ' || fail "nsh must make and package a web app with no network (Dec 30)"
    # A Worker with a Rust server (Dec 30): its crates are fetched first, as a task fetches them from
    # crates.io; then it builds with no network at all, so nothing comes from GitHub or npm. The
    # same app locked to another wasm-bindgen must fail and name the version.
    wc="$(mktemp -d)"
    cp -r "$here/checks/worker-check" "$wc/ok"
    cp -r "$here/checks/worker-check" "$wc/other"
    chmod -R a+rwX "$wc"
    docker run --rm --user harness -e HOME=/tmp -e CARGO_HOME=/w/cargo -v "$wc:/w" --entrypoint sh "$tag" -c '
      set -eu
      cd /w/ok && cargo fetch --locked
      cd /w/other && sed -i "s/^wasm-bindgen = .*/wasm-bindgen = \"=0.2.131\"/" Cargo.toml \
        && rm Cargo.lock && cargo generate-lockfile -q && cargo fetch --locked
    ' || fail "the worker check could not fetch its crates"
    docker run --rm --user harness -e HOME=/tmp -e CARGO_HOME=/w/cargo -e CARGO_NET_OFFLINE=true \
      --network none -v "$wc:/w" --entrypoint sh "$tag" -c '
      set -eu
      cd /w/ok && worker-build --release
      test -s build/index.js && ls build
    ' || fail "worker-build must build a Rust Worker with no network (Dec 30)"
    if out="$(docker run --rm --user harness -e HOME=/tmp -e CARGO_HOME=/w/cargo -e CARGO_NET_OFFLINE=true \
      --network none -v "$wc:/w" --entrypoint sh "$tag" -c 'cd /w/other && worker-build --release' 2>&1)"; then
      fail "a Worker locked to wasm-bindgen 0.2.131 must not build with the image's $(arg WASM_BINDGEN_VERSION)"
    fi
    printf '%s\n' "$out" | tail -n 15
    printf '%s\n' "$out" | grep -q '0\.2\.131' \
      || fail "the wasm-bindgen mismatch must name the version the app asks for"
    docker run --rm --user root -v "$wc:/w" --entrypoint sh "$tag" -c 'rm -rf /w/*'
    rm -rf "$wc"
    for dir in .codex .omp .teumi .config/teumi; do
      docker run --rm --user root --entrypoint stat "$tag" -c '%U %a' "/home/harness/$dir" | grep -qx 'harness 700' \
        || fail "/home/harness/$dir must be owned by harness, mode 700 (M4-009a)"
    done
    syft "$tag" -o spdx-json > "$here/sbom.spdx.json"
    echo "built $tag (sm sha256 $sum); SBOM at images/workspace/sbom.spdx.json"
    ;;
  *)
    echo "usage: build.sh --dry-run | build.sh --build <tag>" >&2
    exit 2
    ;;
esac
