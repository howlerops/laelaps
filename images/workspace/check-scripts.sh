#!/usr/bin/env bash
# Fails when adapters/package-lock.json has a package with an install script that is not in
# allow-scripts.txt, or a package without an integrity hash. Runs in the image build and in
# build.sh --dry-run. Usage: check-scripts.sh [dir with package-lock.json and allow-scripts.txt]
set -euo pipefail
dir="${1:-.}"
python3 -I - "$dir/package-lock.json" "$dir/allow-scripts.txt" <<'PY' 2>/dev/null || node - "$dir/package-lock.json" "$dir/allow-scripts.txt" <<'JS'
import json, sys
lock = json.load(open(sys.argv[1]))
allow = {l.strip() for l in open(sys.argv[2]) if l.strip() and not l.lstrip().startswith("#")}
bad = []
pkgs = [(k, v) for k, v in lock.get("packages", {}).items() if k]
if not pkgs:
    bad.append("the lockfile lists no packages")
for path, p in pkgs:
    name = path.rsplit("node_modules/", 1)[-1]
    if not p.get("integrity"):
        bad.append(f"{name}: no integrity hash")
    if p.get("hasInstallScript") and f"{name}@{p.get('version')}" not in allow:
        bad.append(f"{name}@{p.get('version')}: install script not in allow-scripts.txt")
if bad:
    print("check-scripts: " + "; ".join(bad), file=sys.stderr)
    sys.exit(1)
print(f"check-scripts: {len(pkgs)} packages, all with integrity, {len(allow)} allowed install scripts")
PY
const fs = require("fs");
const [lockPath, allowPath] = process.argv.slice(2);
const lock = JSON.parse(fs.readFileSync(lockPath, "utf8"));
const allow = new Set(fs.readFileSync(allowPath, "utf8").split("\n").map(l => l.trim()).filter(l => l && !l.startsWith("#")));
const pkgs = Object.entries(lock.packages || {}).filter(([k]) => k);
const bad = [];
if (!pkgs.length) bad.push("the lockfile lists no packages");
for (const [path, p] of pkgs) {
  const name = path.split("node_modules/").pop();
  if (!p.integrity) bad.push(`${name}: no integrity hash`);
  if (p.hasInstallScript && !allow.has(`${name}@${p.version}`)) bad.push(`${name}@${p.version}: install script not in allow-scripts.txt`);
}
if (bad.length) { console.error("check-scripts: " + bad.join("; ")); process.exit(1); }
console.log(`check-scripts: ${pkgs.length} packages, all with integrity, ${allow.size} allowed install scripts`);
JS
