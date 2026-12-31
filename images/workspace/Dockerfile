# syntax=docker/dockerfile:1.7
#
# The sprite-machine workspace image (M0-008c, docs/PLAN-v2-ade.md §4.3).
#
# Built only in CI (.github/workflows/workspace-image.yml), never on a laptop. Every input is
# pinned: base images and Bun by digest, rustup-init, Teumi, nsh, wasm-bindgen, worker-build, esbuild and the `sm` binary by sha256, the ACP
# adapters, omp and Codex by the integrity hashes in adapters/package-lock.json. `build.sh --dry-run`
# checks the pins without a docker daemon.
#
# Sandbox SDK 1.0: the image brings its own OS and copies `sandbox-shim` from the
# cloudflare/sandbox image whose tag matches the `@cloudflare/sandbox` package in
# workers/workspace (1.0.3); a mismatch fails with SandboxProtocolError. The Workspace DO runs
# the shim through exec() for Files and DirectoryBackup, so nothing here starts it. CMD is the
# container's main process: the runner.

ARG SANDBOX_IMAGE=docker.io/cloudflare/sandbox:1.0.3@sha256:fc1740c3cba26461f0ab1771287c84018ab2cca43a70ebb823087c85d780aaec
ARG BASE_IMAGE=docker.io/library/node:24.24.0-trixie-slim@sha256:dba4ec110a0d6a2f5c030319586a231e634325e344b80577e25f9cbf303aa6f7
# Bun for omp (oh-my-pi, the default harness under rev 7; it needs Bun >= 1.4.4).
ARG BUN_IMAGE=docker.io/oven/bun:1.4.5-debian@sha256:3dddea58e1f8f2240eca906b023fedb944f9a8352515a35309fd0c879fe00aaa

FROM ${SANDBOX_IMAGE} AS sandbox

FROM ${BUN_IMAGE} AS bun

FROM ${BASE_IMAGE}

ARG RUST_VERSION=1.100.1
ARG RUSTUP_VERSION=1.29.3
ARG RUSTUP_INIT_SHA256=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55
# sha256 of bin/sm, the musl `sm` that CI builds just before the image. Required: the build
# fails without it.
ARG SM_SHA256

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

# OS packages from the base's Debian release. `sudo` lets the runner start harness processes
# as the `harness` user and as no one else (/etc/sudoers.d/runner below). sudo's default
# env_reset drops the runner's environment, so the harness sees only what the runner passes.
# libssl-dev: worker-build (below) links OpenSSL, as do many crates a task builds (Dec 30).
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git gnupg openssh-client sudo build-essential pkg-config libssl-dev \
 && rm -rf /var/lib/apt/lists/*

# The sandbox shim from the matching cloudflare/sandbox image.
COPY --from=sandbox /usr/local/bin/sandbox-shim /usr/local/bin/sandbox-shim

# Bun from the pinned oven/bun image, for omp.
COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
RUN ln -s /usr/local/bin/bun /usr/local/bin/bunx && bun --version

# Users: `runner` runs `sm` and owns its state (~/.sm, 0700); `harness` runs the agent and owns
# /workspace. The harness cannot read the runner's credentials. `~harness/.claude` is Claude
# Code's config dir (M4-008b): the person's own sign-in lands there, and the Workspace DO's sleep
# backup keeps it with the workspace (workers/workspace SLEEP_DIRS), so it must exist. The same
# holds for the other agents' state (M4-009a, docs/ops/agents-in-workspaces.md): Codex's
# CODEX_HOME `~harness/.codex`, omp's `~/.omp`, Teumi's `~/.teumi` and `~/.config/teumi`.
RUN groupadd --system harness \
 && useradd --create-home --home-dir /home/runner --shell /bin/bash runner \
 && useradd --create-home --home-dir /home/harness --gid harness --shell /bin/bash harness \
 && install -d -o runner -g runner -m 0700 /home/runner/.sm \
 && install -d -o runner -g runner -m 0755 /var/lib/laelaps \
 && install -d -o harness -g harness -m 0755 /workspace \
 && install -d -o harness -g harness -m 0700 /home/harness/.claude \
 && install -d -o harness -g harness -m 0700 /home/harness/.codex /home/harness/.omp \
      /home/harness/.teumi /home/harness/.config /home/harness/.config/teumi /home/harness/.local \
 && echo 'runner ALL=(harness) NOPASSWD:SETENV: ALL' > /etc/sudoers.d/runner \
 && chmod 0440 /etc/sudoers.d/runner \
 && visudo -cf /etc/sudoers.d/runner

# Rust, installed system-wide for the harness at a pinned version, with the wasm32 target for
# Workers and browser builds (Dec 29).
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSLo /tmp/rustup-init \
      "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/x86_64-unknown-linux-gnu/rustup-init" \
 && echo "${RUSTUP_INIT_SHA256}  /tmp/rustup-init" | sha256sum -c - \
 && chmod +x /tmp/rustup-init \
 && /tmp/rustup-init -y --no-modify-path --profile minimal \
      --default-toolchain "${RUST_VERSION}" --component rustfmt,clippy \
      --target wasm32-unknown-unknown \
 && rm /tmp/rustup-init \
 && chmod -R a+rX /opt/rustup /opt/cargo \
 && rustc --version && cargo --version && node --version && git --version \
 && rustup target list --installed | grep -qx wasm32-unknown-unknown

# ACP adapters from the committed lockfile. No install script runs unless its package is in
# allow-scripts.txt; check-scripts.sh fails the build if a package wants one that is not listed.
# The official Codex CLI (`@openai/codex`, M4-009a) comes the same way: it has no install script;
# its native binary is the optional dependency `@openai/codex-linux-x64` (an npm alias of
# `@openai/codex@<version>-linux-x64`, pinned with its integrity in the lockfile), which npm ci
# installs for this platform and `bin/codex.js` finds with require.resolve.
COPY adapters/package.json adapters/package-lock.json adapters/allow-scripts.txt /opt/adapters/
COPY check-scripts.sh /opt/adapters/check-scripts.sh
RUN cd /opt/adapters \
 && npm ci --ignore-scripts --no-audit --no-fund \
 && bash check-scripts.sh \
 && ln -s /opt/adapters/node_modules/.bin/claude-agent-acp /usr/local/bin/claude-agent-acp \
 && ln -s /opt/adapters/node_modules/.bin/codex-acp /usr/local/bin/codex-acp \
 && ln -s /opt/adapters/node_modules/.bin/omp /usr/local/bin/omp \
 && ln -s /opt/adapters/node_modules/.bin/codex /usr/local/bin/codex \
 && test -x /opt/adapters/node_modules/@openai/codex-linux-x64/vendor/x86_64-unknown-linux-musl/bin/codex \
 && chmod -R a+rX /opt/adapters \
 && HOME=/tmp/omp-check omp --version && rm -rf /tmp/omp-check \
 && HOME=/tmp/codex-check CODEX_HOME=/tmp/codex-check codex --version && rm -rf /tmp/codex-check

# Teumi (M4-009a, howlerops/teumi): the `teumi` binary of the release tarball, pinned by version
# and by the tarball's sha256 (checked against the release's SHA256SUMS). Only `teumi`: the
# tarball's `teumi-app-tui` needs glibc 2.43, newer than this base's, and the terminal app is not
# used here. `teumi` needs glibc 2.28 (0.1.22; the base is Debian 13). Its ChatGPT sign-in runs in the
# workspace terminal (`teumi auth login --provider chatgpt`); nothing here signs in.
ARG TEUMI_VERSION=0.1.22
ARG TEUMI_SHA256=a22e71bb2958fb19bb6b1abea889ef0ab1bb3d007701b2f0168fbd414d62b190
RUN work="$(mktemp -d)" \
 && curl -fsSLo "$work/teumi.tar.gz" \
      "https://github.com/howlerops/teumi/releases/download/v${TEUMI_VERSION}/teumi-x86_64-unknown-linux-gnu.tar.gz" \
 && echo "${TEUMI_SHA256}  $work/teumi.tar.gz" | sha256sum -c - \
 && tar -xzf "$work/teumi.tar.gz" -C "$work" teumi \
 && install -D -m 0755 "$work/teumi" "/usr/local/lib/teumi/${TEUMI_VERSION}/teumi" \
 && ln -s "/usr/local/lib/teumi/${TEUMI_VERSION}/teumi" /usr/local/bin/teumi \
 && rm -rf "$work" \
 && HOME=/tmp/teumi-check teumi --version && rm -rf /tmp/teumi-check

# nsh (longbridge/nsh, the project behind nsh.dev): the screens of the apps people build here. Its
# installer downloads from GitHub releases, which a cloud task cannot reach, and nsh fetches its web
# runtime on first use the same way, so both come in the image: the release for this platform and
# its web runtime, pinned by version and by sha256 (each checked against the release's .sha256 file
# and GitHub's own digest, Dec 30). Both unpack under nsh/ (bin, runtime/linux, runtime/web,
# components); nsh finds its runtimes next to bin/nsh, so the directory stays whole. It needs glibc
# 2.39 (the base is Debian 13). build.sh then makes and packages a small web app with no network.
ARG NSH_VERSION=0.9.0
ARG NSH_SHA256=d6fd87bed647299bafbe81da9b1f5d65a035e4c8af420a237c285cbd632cd200
ARG NSH_WEB_SHA256=25b0b940799c221c70b54a1e4716808fce2d1c844f84216d46f3bdda8ecfb32f
RUN work="$(mktemp -d)" \
 && rel="https://github.com/longbridge/nsh/releases/download/v${NSH_VERSION}" \
 && curl -fsSLo "$work/nsh.tar.gz" "$rel/nsh-linux-x86_64.tar.gz" \
 && echo "${NSH_SHA256}  $work/nsh.tar.gz" | sha256sum -c - \
 && curl -fsSLo "$work/web.tar.gz" "$rel/nsh-web.tar.gz" \
 && echo "${NSH_WEB_SHA256}  $work/web.tar.gz" | sha256sum -c - \
 && install -d "/usr/local/lib/nsh/${NSH_VERSION}" \
 && tar -xzf "$work/nsh.tar.gz" -C "/usr/local/lib/nsh/${NSH_VERSION}" --strip-components=1 nsh \
 && tar -xzf "$work/web.tar.gz" -C "/usr/local/lib/nsh/${NSH_VERSION}" --strip-components=1 nsh \
 && test -x "/usr/local/lib/nsh/${NSH_VERSION}/bin/nsh" \
 && test -s "/usr/local/lib/nsh/${NSH_VERSION}/runtime/web/nsh-browser.wasm" \
 && chmod -R a+rX,go-w "/usr/local/lib/nsh/${NSH_VERSION}" \
 && ln -s "/usr/local/lib/nsh/${NSH_VERSION}/bin/nsh" /usr/local/bin/nsh \
 && rm -rf "$work" \
 && HOME=/tmp/nsh-check nsh --version && rm -rf /tmp/nsh-check

# The build tools of an app with a Rust server on Cloudflare Workers (Dec 30): worker-build, and the
# wasm-bindgen and esbuild it runs. On its own worker-build downloads wasm-bindgen from GitHub
# releases (which a cloud task cannot reach) and esbuild from npm; WASM_BINDGEN_BIN and ESBUILD_BIN
# point it at these instead, so a build needs only crates.io. wasm-opt is left out (318 MB): an app
# sets `wasm-opt = false` under [package.metadata.wasm-pack.profile.release], else worker-build
# downloads it. Each pinned by version and sha256:
# - wasm-bindgen 0.2.129 (github.com/wasm-bindgen/wasm-bindgen), the x86_64 musl release; the
#   sha256 matches the release's .sha256sum file and GitHub's digest. An app's Cargo.lock must ask
#   for this same wasm-bindgen: build.sh checks that another version fails and says so.
# - worker-build 0.8.7 (cloudflare/workers-rs), which has no release binary: its crate from
#   crates.io (sha256 as crates.io lists it), built here with its own Cargo.lock (--locked).
# - esbuild 0.28.2 (evanw/esbuild), the @esbuild/linux-x64 npm tarball, the version worker-build
#   0.8.7 asks for (sha512 matches npm's integrity).
ARG WASM_BINDGEN_VERSION=0.2.129
ARG WASM_BINDGEN_SHA256=82d12bb940e2d4e72e0d5605387fc1b8ca179044e012b620f0ce4e7440e8320e
ARG WORKER_BUILD_VERSION=0.8.7
ARG WORKER_BUILD_SHA256=1051c05ef088889a30ad3bad40c22a716ba8ca8d02a3fb01cef8c143ba952222
ARG ESBUILD_VERSION=0.28.2
ARG ESBUILD_SHA256=9573bb2233aab0f9ea7647d5cca9726113cc1768de61d66b17267f4db84488f6
RUN work="$(mktemp -d)" \
 && wb="wasm-bindgen-${WASM_BINDGEN_VERSION}-x86_64-unknown-linux-musl" \
 && curl -fsSLo "$work/wb.tar.gz" \
      "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/${WASM_BINDGEN_VERSION}/${wb}.tar.gz" \
 && echo "${WASM_BINDGEN_SHA256}  $work/wb.tar.gz" | sha256sum -c - \
 && tar -xzf "$work/wb.tar.gz" -C "$work" "${wb}/wasm-bindgen" \
 && install -m 0755 "$work/${wb}/wasm-bindgen" /usr/local/bin/wasm-bindgen \
 && curl -fsSLo "$work/esbuild.tgz" \
      "https://registry.npmjs.org/@esbuild/linux-x64/-/linux-x64-${ESBUILD_VERSION}.tgz" \
 && echo "${ESBUILD_SHA256}  $work/esbuild.tgz" | sha256sum -c - \
 && tar -xzf "$work/esbuild.tgz" -C "$work" package/bin/esbuild \
 && install -m 0755 "$work/package/bin/esbuild" /usr/local/bin/esbuild \
 && curl -fsSLo "$work/worker-build.crate" \
      "https://static.crates.io/crates/worker-build/worker-build-${WORKER_BUILD_VERSION}.crate" \
 && echo "${WORKER_BUILD_SHA256}  $work/worker-build.crate" | sha256sum -c - \
 && tar -xzf "$work/worker-build.crate" -C "$work" \
 && CARGO_HOME="$work/cargo" CARGO_TARGET_DIR="$work/target" cargo install --locked --root /usr/local \
      --path "$work/worker-build-${WORKER_BUILD_VERSION}" \
 && rm -rf "$work" \
 && wasm-bindgen --version | grep -qx "wasm-bindgen ${WASM_BINDGEN_VERSION}" \
 && esbuild --version | grep -qx "${ESBUILD_VERSION}" \
 && worker-build --version
ENV WASM_BINDGEN_BIN=/usr/local/bin/wasm-bindgen ESBUILD_BIN=/usr/local/bin/esbuild

# Claude Code (M4-008b, docs/ops/harness-login.md): the unmodified binary as Anthropic publishes
# it, so the person can sign in with their own Claude account in the workspace terminal and use
# it there, as on any Linux box. Nothing in the image signs in or holds a credential for it.
# Pinned by version. The build checks the release's manifest.json against Anthropic's release
# signing key (the fingerprint is pinned; code.claude.com/docs/en/setup, "Binary integrity and
# code signing") and the binary against the manifest's sha256 for linux-x64, then prints that
# sha256 for the build log. Updates are off (DISABLE_AUTOUPDATER, DISABLE_UPDATES in the
# terminal's env): a new version is a new pin here.
ARG CLAUDE_CODE_VERSION=2.1.353
ARG CLAUDE_CODE_KEY_FINGERPRINT=31DDDE24DDFAB679F42D7BD2BAA929FF1A7ECACE
RUN work="$(mktemp -d)" \
 && export GNUPGHOME="$work/gnupg" \
 && install -d -m 0700 "$GNUPGHOME" \
 && rel="https://downloads.claude.ai/claude-code-releases/${CLAUDE_CODE_VERSION}" \
 && curl -fsSLo "$work/key.asc" https://downloads.claude.ai/keys/claude-code.asc \
 && gpg --batch --quiet --import "$work/key.asc" \
 && curl -fsSLo "$work/manifest.json" "$rel/manifest.json" \
 && curl -fsSLo "$work/manifest.json.sig" "$rel/manifest.json.sig" \
 && gpg --batch --status-fd 1 --verify "$work/manifest.json.sig" "$work/manifest.json" > "$work/verify.txt" \
 && grep -Eq "^\[GNUPG:\] VALIDSIG .* ${CLAUDE_CODE_KEY_FINGERPRINT}\$" "$work/verify.txt" \
 && want="$(node -e 'const m = require(process.argv[1]); const p = (m.platforms || {})["linux-x64"]; if (!p || !/^[0-9a-f]{64}$/.test(p.checksum)) process.exit(1); process.stdout.write(p.checksum)' "$work/manifest.json")" \
 && curl -fsSLo "$work/claude" "$rel/linux-x64/claude" \
 && echo "${want}  $work/claude" | sha256sum -c - \
 && echo "claude-code ${CLAUDE_CODE_VERSION} linux-x64 sha256 ${want}" \
 && install -D -m 0755 "$work/claude" "/usr/local/lib/claude-code/${CLAUDE_CODE_VERSION}/claude" \
 && ln -s "/usr/local/lib/claude-code/${CLAUDE_CODE_VERSION}/claude" /usr/local/bin/claude \
 && rm -rf "$work" \
 && HOME=/tmp/claude-check CLAUDE_CONFIG_DIR=/tmp/claude-check DISABLE_AUTOUPDATER=1 claude --version \
 && rm -rf /tmp/claude-check

# The runner itself: the musl `sm` CI built, checked against SM_SHA256. `laelaps` (the product's
# name) is a symlink to it; everything in the sandbox keeps calling `sm`.
COPY bin/sm /usr/local/bin/sm
RUN test -n "${SM_SHA256}" \
 && echo "${SM_SHA256}  /usr/local/bin/sm" | sha256sum -c - \
 && chmod 0755 /usr/local/bin/sm \
 && ln -s sm /usr/local/bin/laelaps \
 && /usr/local/bin/sm --version \
 && /usr/local/bin/laelaps --version

# M4-014d: the commit check for every repo in the workspace (system git config, root-owned): it
# refuses a commit that adds a sign-in, key or private dotfile, then runs the repo's own hook.
# The outbound handler checks every push to GitHub again, outside the container.
COPY git-hooks/pre-commit /usr/local/share/laelaps/git-hooks/pre-commit
RUN chmod 0755 /usr/local/share/laelaps/git-hooks/pre-commit \
 && git config --system core.hooksPath /usr/local/share/laelaps/git-hooks

ENV HOME=/home/runner SM_STATE_DIR=/home/runner/.sm SM_WORKSPACE=/workspace
WORKDIR /workspace
USER runner

# A label only, so the same Dockerfile can build a second image with another digest (the
# preview env's `workspace-next`, for the sandbox-fork spike's image bump, M0-010).
ARG IMAGE_REV=
LABEL sm.image.rev="${IMAGE_REV}"

# The runner is the main process. The Workspace DO gives it a short-lived machine credential
# in the start() env (M4-002); `sm --host sandbox` keeps it in memory and dials the hub.
CMD ["sm", "--host", "sandbox"]
