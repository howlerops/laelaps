#!/usr/bin/env bash
# An app made with nsh runs in a preview (APP-007): makes one as `nsh init` does, packages it for the web,
# serves it as the app Worker serves an app in its frame (crates/app-worker/examples/preview.rs) and
# opens it in a headless Chrome. The page has to show the app's own words, so its script and its
# WebAssembly ran without an origin and under the preview's policy. And what it asks at /api/ has to get to
# its own server (APP-008), as it does once an app is live.
#
#   scripts/preview-nsh.sh CHROME
set -euo pipefail

chrome="${1:?the browser to open it in}"
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
work="$(mktemp -d)"
server=
trap '[ -z "$server" ] || kill "$server" 2>/dev/null || true; rm -rf "$work"' EXIT

nsh init "$work/app" --name Bars --template ts
cat > "$work/app/App.tsx" <<'TSX'
import { mount, signal, Text, View } from "nsh";
import { Button } from "nsh/base";

const sorted = signal([3, 1, 2]);
sorted.set([...sorted()].sort());
const said = signal("nothing yet");
void fetch("/api/notes?of=ann").then(async (answer) => said.set(await answer.text()));

mount(() => (
  <View class="flex-1 p-6">
    <Text>{`In order: ${sorted().join(", ")}`}</Text>
    <Text>{`The server said: ${said()}`}</Text>
    <Button onPress={() => sorted.set([])}>
      <Text>Start over</Text>
    </Button>
  </View>
));
TSX
(cd "$work/app" && nsh package --target web)
built="$work/app/.nsh/out/Bars"

# What the hub copies of it (crates/hub/src/apps/folder.rs): not the packed twins, and at most 12 MB.
size="$(find "$built" -type f ! -name '*.br' ! -name '*.gz' -printf '%s\n' | awk '{ n += $1 } END { print n }')"
echo "the built app: $((size / 1024)) KB"
[ "$size" -lt $((12 * 1024 * 1024)) ] || { echo "too large for a preview" >&2; exit 1; }

(cd "$root" && cargo build -q -p app-worker --example preview)
target="${CARGO_TARGET_DIR:-$root/target}"
"$target/debug/examples/preview" "$built" > "$work/address" 2> "$work/server.log" &
server=$!
for _ in $(seq 50); do [ -s "$work/address" ] && break; sleep 0.1; done

"$chrome" --headless=new --no-sandbox --disable-gpu --user-data-dir="$work/profile" \
  --virtual-time-budget=30000 --enable-logging=stderr --dump-dom "$(cat "$work/address")" \
  > "$work/page.html" 2> "$work/chrome.log" || true
if ! grep -q 'In order: 1, 2, 3' "$work/page.html" || ! grep -q 'The server said: api/notes?of=ann' "$work/page.html"; then
  echo "an nsh app doesn't run in a preview. The page:" >&2
  head -c 4000 "$work/page.html" >&2
  echo "--- the files it asked for that are not there" >&2
  cat "$work/server.log" >&2
  echo "--- the browser" >&2
  grep -iE 'console|refused|blocked|error' "$work/chrome.log" | head -40 >&2
  exit 1
fi
echo "an nsh app runs in a preview"
