#!/usr/bin/env bash
# An agent's tools in the cloud (crates/hub/tests/cloud_tools.rs): gives this machine the parts of a
# cloud workspace that the runner's sandbox mode counts on, then runs the suite against a local hub.
# The parts, as images/workspace has them: the `harness` user that agents run as, /workspace, and the
# name `hub.internal`. They stay behind, so it is for a test machine (Linux, root or sudo).
#   TEUMI_BIN=<a teumi binary> bash scripts/cloud-tools-test.sh
set -euo pipefail
REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)
: "${TEUMI_BIN:?names a teumi binary, e.g. of scripts/pinned-teumi.sh}"
as_root() { if [[ $(id -u) == 0 ]]; then "$@"; else sudo -n "$@"; fi; }

id harness >/dev/null 2>&1 || as_root useradd --create-home harness
as_root install -d -o harness -g harness -m 0777 /workspace
grep -qw hub.internal /etc/hosts || echo "127.0.0.1 hub.internal" | as_root tee -a /etc/hosts >/dev/null

# Where the harness user can read: not a home directory.
CLOUD_TEST_DIR=$(mktemp -d /tmp/cloud-tools.XXXXXX)
trap 'as_root rm -rf "$CLOUD_TEST_DIR"' EXIT
chmod 755 "$CLOUD_TEST_DIR"
export CLOUD_TEST_DIR TEUMI_DIR=$CLOUD_TEST_DIR/bin SM_BIN=$CLOUD_TEST_DIR/bin/sm
mkdir "$TEUMI_DIR"
install -m 755 "$TEUMI_BIN" "$TEUMI_DIR/teumi"
# Agents start as `sudo -n -E -H -u harness -- <command>`. A workspace's sudo keeps the environment (-E);
# Ubuntu's new one (sudo-rs) ignores that, so there the runner finds this one first, which hands it over.
if [[ -n ${NO_SUDO_E:-} ]] || as_root sudo -n -E true 2>&1 | grep -q 'not supported'; then
  cat >"$TEUMI_DIR/sudo" <<'SUDO'
#!/usr/bin/env bash
set -euo pipefail
[[ "$*" == "-n -E -H -u harness -- "* ]] || exec /usr/bin/sudo "$@"
shift 6
kept=()
while IFS= read -r -d '' pair; do
  case $pair in HOME=*|PATH=*|USER=*|LOGNAME=*|SHELL=*|_=*) ;; *) kept+=("$pair") ;; esac
done < <(env -0)
exec /usr/bin/sudo -n -H -u harness -- /usr/bin/env "${kept[@]}" "$@"
SUDO
  chmod 755 "$TEUMI_DIR/sudo"
fi
(cd "$REPO" && cargo build -q -p runner --bin sm)
install -m 755 "${CARGO_TARGET_DIR:-$REPO/target}/debug/sm" "$SM_BIN"
bash "$REPO/scripts/hub-test.sh" cloud_tools
