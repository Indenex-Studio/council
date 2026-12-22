#!/usr/bin/env bash
# Release a new Council version in two steps, because GitHub doesn't test the tag: the bump is merged
# and proven like any other change (docs/proof.md), then that exact main commit is tagged.
#   scripts/release.sh --bump 0.2.0   # on a branch: commit the new version everywhere
#   scripts/release.sh 0.2.0          # on the merged, proven main: tag it and push the tag
# GitHub Actions then builds and signs the app, and installed copies offer the update.
set -euo pipefail
usage="usage: scripts/release.sh [--bump] <version, e.g. 0.2.0>"
bump=
[ "${1:-}" = "--bump" ] && { bump=1; shift; }
v="${1:?$usage}"
[[ "$v" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "version must look like 1.2.3" >&2; exit 1; }
cd "$(dirname "$0")/.."
[ -z "$(git status --porcelain)" ] || { echo "commit or stash your changes first" >&2; exit 1; }
git rev-parse -q --verify "refs/tags/v$v" >/dev/null && { echo "v$v already exists" >&2; exit 1; }

if [ -n "$bump" ]; then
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
  echo "Committed the bump to v$v. Prove it, merge it, then run scripts/release.sh $v on main."
  exit 0
fi

git fetch -q origin main
[ "$(git rev-parse HEAD)" = "$(git rev-parse origin/main)" ] || { echo "check out the latest origin/main first" >&2; exit 1; }
current="$(python3 -c 'import json; print(json.load(open("package.json"))["version"])')"
[ "$current" = "$v" ] || { echo "main is at version $current: merge the bump first (scripts/release.sh --bump $v)" >&2; exit 1; }
git tag -a "v$v" -m "Council v$v"
git push origin "v$v"
echo "Pushed v$v. The build takes ~10 minutes: https://github.com/Indenex-Studio/council/actions"
