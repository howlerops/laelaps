#!/usr/bin/env bash
# End-to-end check of the omp bridge (M7-006) against real omp, with no provider account:
# omp (scripted model) -> packages/omp-bridge -> unix socket -> `sm omp-bridge` -> TurnEvents.
#
# Needs omp on PATH (bun add -g @oh-my-pi/pi-coding-agent) or OMP=/path/to/omp, and cargo.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
omp="${OMP:-$(command -v omp || true)}"
[ -n "$omp" ] || { echo "skip: omp is not installed"; exit 0; }

work="$(mktemp -d)"
trap 'kill "${sm_pid:-}" 2>/dev/null || true; rm -rf "$work"' EXIT
echo hi > "$work/hello.txt"
sock="$work/sm.sock"

cargo build -q -p runner --bin sm --manifest-path "$repo/Cargo.toml"
"$repo/target/debug/sm" omp-bridge --listen "$sock" --thread th_e2e > "$work/events.jsonl" &
sm_pid=$!
for _ in $(seq 50); do [ -S "$sock" ] && break; sleep 0.1; done

# A throwaway HOME so the run neither reads nor writes the real ~/.omp.
(cd "$work" && HOME="$work/home" SM_OMP_BRIDGE="$sock" "$omp" -p --no-session --offline \
  -e "$here/fake-provider.ts" -e "$here/../index.ts" --model smfake/fake "read hello.txt" </dev/null)
wait "$sm_pid"

types="$(sed -E 's/.*"event":\{"type":"([A-Za-z]+)".*/\1/' "$work/events.jsonl" | tr '\n' ' ')"
want="UserMessage RunStarted ToolCallStart ToolCallArgs ToolCallResult ToolCallEnd TextMessageStart TextMessageContent TextMessageEnd RunFinished "
echo "events: $types"
[ "$types" = "$want" ] || { echo "FAIL: expected $want"; cat "$work/events.jsonl"; exit 1; }
echo "ok: real omp -> bridge -> sm produced a complete run"
