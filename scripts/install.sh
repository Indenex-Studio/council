#!/usr/bin/env bash
# Install (or reinstall) the latest Council release for this user. Run it inside the distrobox that has
# claude, codex, git and gh (Council runs there, using the box's WebKit):
#   scripts/install.sh            # latest release
#   scripts/install.sh v0.1.3     # a specific one
#   scripts/install.sh edge       # the newest build of main (unreleased; see .github/workflows/main.yml)
# It installs ~/.local/share/council/app/council and an app-menu entry that starts it in this box.
# After this, Council updates itself; you don't need to run this again.
set -euo pipefail
repo="Indenex/council"
tag="${1:-}"
box="${CONTAINER_ID:-}"
[ -n "$box" ] || { echo "Run this inside your distrobox (distrobox enter <name>)." >&2; exit 1; }
dir="$HOME/.local/share/council/app"
apps="$HOME/.local/share/applications"
icons="$HOME/.local/share/icons/hicolor/128x128/apps"
# The release's own signature, made with the key that the app's update check trusts
# (src-tauri/tauri.conf.json). Minisign: Ed25519 over the file's BLAKE2b hash.
verify() {  # verify <file> <signature>
  local key="RWSCUtFmekzzTVlcOa4WTdqUWV7foVHydPeBsZ+/mcslOdqVEuEaY6Wy" work="$1.check"
  command -v openssl >/dev/null || { echo "openssl is missing: it checks the download. Install it, then run this again." >&2; return 1; }
  mkdir -p "$work"
  base64 -d "$2" | sed -n 2p | base64 -d > "$work/sig"
  base64 -d <<<"$key" > "$work/key"
  if [ "$(head -c 2 "$work/sig")" = ED ] && [ "$(wc -c < "$work/sig")" = 74 ] && cmp -s <(tail -c +3 "$work/sig" | head -c 8) <(tail -c +3 "$work/key" | head -c 8); then
    { printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; tail -c 32 "$work/key"; } > "$work/pub"
    tail -c 64 "$work/sig" > "$work/raw"
    openssl dgst -blake2b512 -binary "$1" > "$work/hash"
    openssl pkeyutl -verify -pubin -keyform DER -inkey "$work/pub" -rawin -in "$work/hash" -sigfile "$work/raw" >/dev/null 2>&1 && return 0
  fi
  echo "The download's signature doesn't match Council's key, so nothing was installed." >&2
  return 1
}
# A path as one argument of a menu entry's Exec line.
exec_arg() {
  case "$1" in *[!A-Za-z0-9/._+,:@=-]*) printf '"%s"' "$(printf '%s' "$1" | sed -e 's/[\\"`$]/\\&/g' -e 's/\\/\\\\/g' -e 's/%/%%/g')" ;; *) printf '%s' "$1" ;; esac
}

mkdir -p "$dir" "$apps" "$icons"

# Beside the app, so that the new one replaces the old one in a single step.
tmp="$(mktemp -d "$dir/.install.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
gh release download ${tag:+"$tag"} --repo "$repo" --pattern 'council-linux-x86_64' --pattern 'council-linux-x86_64.sig' --pattern 'council.png' --dir "$tmp"
if [ "$tag" = edge ]; then echo "Edge builds aren't signed, so this one can't be checked."
else verify "$tmp/council-linux-x86_64" "$tmp/council-linux-x86_64.sig"; fi
chmod +x "$tmp/council-linux-x86_64"
mv -f "$tmp/council-linux-x86_64" "$dir/council"
[ -f "$tmp/council.png" ] && cp -f "$tmp/council.png" "$icons/council.png"

# Earlier releases were AppImages; remove that copy so the menu has one Council.
rm -f "$HOME/Applications/Council.AppImage"

# Council writes its own menu entry (docs/startup-packaging.md). Versions up to v0.1.69 don't know the
# command and would open their window instead, so look before running it.
if grep -qaF council-shortcut-v1 "$dir/council"; then
  "$dir/council" shortcut --box "$box"
else
  entry="$apps/council.desktop"
  cat > "$tmp/entry" <<DESK
[Desktop Entry]
Type=Application
Name=Council
Comment=Claude and ChatGPT together, locally
Exec=distrobox enter $box -- $(exec_arg "$dir/council")
Icon=council
Terminal=false
Categories=Utility;Development;
StartupWMClass=council
DESK
  # Replace only what this script wrote, for whichever box. Any other entry is yours, or starts Council
  # through its launcher, which starts older versions too.
  if [ ! -e "$entry" ] && [ ! -L "$entry" ] ||
    { [ -f "$entry" ] && [ ! -L "$entry" ] && [ -w "$entry" ] &&
      sed "s/^Exec=distrobox enter [A-Za-z0-9_.-]* -- /Exec=distrobox enter $box -- /" "$entry" | cmp -s - "$tmp/entry"; }; then
    chmod 644 "$tmp/entry"
    mv -f "$tmp/entry" "$entry"
  else
    echo "Kept the menu entry that is there: $entry"
  fi
fi
command -v update-desktop-database >/dev/null && update-desktop-database "$apps" 2>/dev/null || true
echo "Installed $dir/council (runs in distrobox \"$box\"). Open Council from your app menu."
