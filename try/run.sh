#!/usr/bin/env bash
set -euo pipefail
image=$IMAGE
# Its own machine, of the same size as the live one. It ends and goes away by itself after 25 minutes.
flyctl machine run "$image" -a "$APP" --name try-45 --region sjc --vm-size performance-2x --vm-memory 4096 \
  --rm --restart no --detach --skip-dns-registration --entrypoint /bin/sh -- -c \
  '(cd /tmp && ffmpeg -nostdin -v error -i https://raw.githubusercontent.com/revdotcom/speech-datasets/main/earnings21/media/4344338.mp3 -c copy talk.mp3 && nproc > info && talks read talk.mp3 --model /small.bin --json > out 2> err; echo "ended $?" > ended) & sleep 2000'
id=$(flyctl machine list -a "$APP" --json | jq -r '.[] | select(.name == "try-45") | .id')
at() { flyctl machine exec "$id" "$1" -a "$APP" --timeout 30; }
for _ in $(seq 170); do
  sleep 10
  if at "cat /tmp/ended" 2>/dev/null | grep -q ended; then break; fi
done
at "cat /tmp/ended /tmp/info"
at "tail -n 2 /tmp/err"
at "sh -c 'gzip -c /tmp/out | base64 -w0'" | tr -d '\r\n ' | base64 -d | gunzip > out.jsonl
wc out.jsonl
base=https://raw.githubusercontent.com/revdotcom/speech-datasets/main/earnings21/transcripts
curl -fsSL -o ref.nlp $base/nlp_references/4344338.nlp
curl -fsSL -o tags.json $base/wer_tags/4344338.wer_tag.json
python3 try/score.py ref.nlp tags.json out.jsonl
echo "== the text"
jq -r '.segments[].text' out.jsonl
