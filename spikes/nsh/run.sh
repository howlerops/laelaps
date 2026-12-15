#!/usr/bin/env bash
# M7-004 nsh.dev spike: starts the mock hub, runs the thread screen's flow test headless, then
# builds the same app for the terminal and the web. Needs `nsh` (nsh.dev) and `bun` on PATH.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
port="${PORT:-8789}"
PORT="$port" bun "$here/mock-hub.ts" &
hub=$!
trap 'kill $hub 2>/dev/null || true' EXIT
sleep 1
cd "$here/thread"
export SM_HUB_WS="ws://127.0.0.1:$port" SM_THREAD=th_1
nsh test "$@"
