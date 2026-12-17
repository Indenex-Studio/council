#!/usr/bin/env bash
# Runs the artifact sandbox self-test inside the real app window (needs a desktop session).
# Uses throwaway data folders; your own Council data is not touched.
#   1. control run: a deliberately weakened sandbox must be caught by the probe
#   2. real run: every escape attempt must be blocked and Mermaid must render
set -euo pipefail
bin="${1:-src-tauri/target/debug/council}"
status=0
for mode in sandbox-control sandbox; do
  tmp="$(mktemp -d)"
  XDG_DATA_HOME="$tmp/data" XDG_CONFIG_HOME="$tmp/config" COUNCIL_SELFTEST="$mode" timeout 120 "$bin" 2>/dev/null || status=1
  rm -rf "$tmp"
done
exit $status
