#!/usr/bin/env bash
# Release a new Council version: bump the version everywhere, commit, tag and push.
# GitHub Actions then builds the signed AppImage and installed copies offer the update.
# GitHub doesn't test the tag. Release only from a main that a cloud worker has proven (docs/proof.md).
#   scripts/release.sh 0.2.0
set -euo pipefail
v="${1:?usage: scripts/release.sh <version, e.g. 0.2.0>}"
[[ "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "version must look like 1.2.3" >&2; exit 1; }
cd "$(dirname "$0")/.."
[ -z "$(git status --porcelain)" ] || { echo "commit or stash your changes first" >&2; exit 1; }
git rev-parse -q --verify "refs/tags/v$v" >/dev/null && { echo "v$v already exists" >&2; exit 1; }
python3 - "$v" <<'PY'
import json, re, sys
v = sys.argv[1]
for p in ("package.json", "src-tauri/tauri.conf.json"):
    d = json.load(open(p)); d["version"] = v
    open(p, "w").write(json.dumps(d, indent=2) + "\n")
p = "src-tauri/Cargo.toml"; s = open(p).read()
open(p, "w").write(re.sub(r'(?m)^version = "[^"]*"', f'version = "{v}"', s, count=1))
PY
(cd src-tauri && cargo update -q -p council --offline 2>/dev/null || cargo check -q)
npm install --package-lock-only --ignore-scripts -q
git add package.json package-lock.json src-tauri/tauri.conf.json src-tauri/Cargo.toml src-tauri/Cargo.lock
git commit -q -m "release: v$v"
git tag -a "v$v" -m "Council v$v"
git push origin HEAD "v$v"
echo "Pushed v$v. The build takes ~10 minutes: https://github.com/Indenex/council/actions"
