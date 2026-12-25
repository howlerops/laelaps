#!/usr/bin/env bash
# run.sh <talks dir> <model> <threads> [prefix command...]
set -euo pipefail
dir=$1 model=$2 threads=$3; shift 3
for t in 30s 5min 45min; do
  echo "== $t, $(basename "$model"), $threads threads"
  "$@" services/talks/target/release/talks read "$dir/$t.m4a" --model "$model" --threads "$threads" --json >heard.jsonl 2>err.txt || { cat err.txt; exit 1; }
  tail -1 err.txt; [ "$(wc -l <heard.jsonl)" -gt 0 ]
  python3 bench/score.py "$dir/$t.json" heard.jsonl
done
