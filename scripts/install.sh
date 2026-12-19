#!/usr/bin/env bash
# Install (or reinstall) the latest Council release for this user. Run it inside the distrobox that has
# claude, codex, git and gh (Council runs there, using the box's WebKit):
#   scripts/install.sh            # latest release
#   scripts/install.sh v0.1.3     # a specific one
# It installs ~/.local/share/council/app/council and an app-menu entry that starts it in this box.
# After this, Council updates itself; you don't need to run this again.
set -euo pipefail
repo="Indenex/council"
tag="${1:-}"
box="${CONTAINER_ID:-}"
[ -n "$box" ] || { echo "Run this inside your distrobox (distrobox enter <name>)." >&2; exit 1; }
dir="$HOME/.local/share/council/app"
mkdir -p "$dir" "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/128x128/apps"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
gh release download ${tag:+"$tag"} --repo "$repo" --pattern 'council-linux-x86_64' --pattern 'council.png' --dir "$tmp"
chmod +x "$tmp/council-linux-x86_64"
# Check the downloaded helper in this distrobox before replacing the installed binary.
command -v jq >/dev/null || { echo "Council needs jq for the worker isolation check." >&2; exit 1; }
check_worker_isolation() {
  local hello probe_fd result
  hello="$(echo '{"op":"hello"}' | "$tmp/council-linux-x86_64" node)" || return 1
  jq -se 'length == 1 and .[0].ok == true' <<<"$hello" >/dev/null || return 1
  if jq -e 'has("worker_isolation")' <<<"$hello" >/dev/null; then
    jq -e '.worker_isolation == true' <<<"$hello" >/dev/null
    return
  fi
  # Only an explicitly selected legacy release may lack this field. Exercise
  # the same mount options independently, never override a reported failure.
  [ -n "$tag" ] || return 1
  exec {probe_fd}<"$HOME" || return 1
  result="$(/usr/bin/bwrap --die-with-parent --dev-bind / / --bind-fd "$probe_fd" "$HOME" \
    --perms 0700 --tmpfs /var/tmp --chdir "$HOME" --setenv TMPDIR /var/tmp \
    --setenv TMP /var/tmp --setenv TEMP /var/tmp -- /usr/bin/mktemp --tmpdir council-probe.XXXXXXXXXX)" || return 1
  exec {probe_fd}<&-
  [[ "$result" == /var/tmp/council-probe.* ]]
}
if ! check_worker_isolation; then
  echo "Worker isolation failed. Check Council and Bubblewrap support for --bind-fd, --perms, --tmpfs and namespaces in this distrobox." >&2
  exit 1
fi
mv -f "$tmp/council-linux-x86_64" "$dir/council"
[ -f "$tmp/council.png" ] && cp -f "$tmp/council.png" "$HOME/.local/share/icons/hicolor/128x128/apps/council.png"

# Earlier releases were AppImages; remove that copy so the menu has one Council.
rm -f "$HOME/Applications/Council.AppImage"

cat > "$HOME/.local/share/applications/council.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=Council
Comment=Claude and ChatGPT together, locally
Exec=distrobox enter $box -- $dir/council
Icon=council
Terminal=false
Categories=Utility;Development;
StartupWMClass=council
DESK
command -v update-desktop-database >/dev/null && update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
echo "Installed $dir/council (runs in distrobox \"$box\"). Open Council from your app menu."
