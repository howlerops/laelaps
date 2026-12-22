# syntax=docker/dockerfile:1.7
#
# The sprite-machine workspace image (M0-008c, docs/PLAN-v2-ade.md §4.3).
#
# Built only in CI (.github/workflows/workspace-image.yml), never on a laptop. Every input is
# pinned: base images and Bun by digest, rustup-init and the `sm` binary by sha256, the ACP
# adapters and omp by the integrity hashes in adapters/package-lock.json. `build.sh --dry-run`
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
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      ca-certificates curl git gnupg openssh-client sudo build-essential pkg-config \
 && rm -rf /var/lib/apt/lists/*

# The sandbox shim from the matching cloudflare/sandbox image.
COPY --from=sandbox /usr/local/bin/sandbox-shim /usr/local/bin/sandbox-shim

# Bun from the pinned oven/bun image, for omp.
COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
RUN ln -s /usr/local/bin/bun /usr/local/bin/bunx && bun --version

# Users: `runner` runs `sm` and owns its state (~/.sm, 0700); `harness` runs the agent and owns
# /workspace. The harness cannot read the runner's credentials. `~harness/.claude` is Claude
# Code's config dir (M4-008b): the person's own sign-in lands there, and the Workspace DO's sleep
# backup keeps it with the workspace (workers/workspace SLEEP_DIRS), so it must exist.
RUN groupadd --system harness \
 && useradd --create-home --home-dir /home/runner --shell /bin/bash runner \
 && useradd --create-home --home-dir /home/harness --gid harness --shell /bin/bash harness \
 && install -d -o runner -g runner -m 0700 /home/runner/.sm \
 && install -d -o harness -g harness -m 0755 /workspace \
 && install -d -o harness -g harness -m 0700 /home/harness/.claude \
 && echo 'runner ALL=(harness) NOPASSWD:SETENV: ALL' > /etc/sudoers.d/runner \
 && chmod 0440 /etc/sudoers.d/runner \
 && visudo -cf /etc/sudoers.d/runner

# Rust, installed system-wide for the harness at a pinned version.
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSLo /tmp/rustup-init \
      "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/x86_64-unknown-linux-gnu/rustup-init" \
 && echo "${RUSTUP_INIT_SHA256}  /tmp/rustup-init" | sha256sum -c - \
 && chmod +x /tmp/rustup-init \
 && /tmp/rustup-init -y --no-modify-path --profile minimal \
      --default-toolchain "${RUST_VERSION}" --component rustfmt,clippy \
 && rm /tmp/rustup-init \
 && chmod -R a+rX /opt/rustup /opt/cargo \
 && rustc --version && cargo --version && node --version && git --version

# ACP adapters from the committed lockfile. No install script runs unless its package is in
# allow-scripts.txt; check-scripts.sh fails the build if a package wants one that is not listed.
COPY adapters/package.json adapters/package-lock.json adapters/allow-scripts.txt /opt/adapters/
COPY check-scripts.sh /opt/adapters/check-scripts.sh
RUN cd /opt/adapters \
 && npm ci --ignore-scripts --no-audit --no-fund \
 && bash check-scripts.sh \
 && ln -s /opt/adapters/node_modules/.bin/claude-agent-acp /usr/local/bin/claude-agent-acp \
 && ln -s /opt/adapters/node_modules/.bin/codex-acp /usr/local/bin/codex-acp \
 && ln -s /opt/adapters/node_modules/.bin/omp /usr/local/bin/omp \
 && chmod -R a+rX /opt/adapters \
 && HOME=/tmp/omp-check omp --version && rm -rf /tmp/omp-check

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
