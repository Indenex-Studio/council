#!/usr/bin/env bash
# Install (or reinstall) the latest Council release for this user, on the host:
#   ~/Applications/Council.AppImage, plus a menu entry and icon.
# After this, Council updates itself; you don't need to run this again.
#   scripts/install.sh            # latest release
#   scripts/install.sh v0.1.0     # a specific one
set -euo pipefail
repo="Indenex/council"
tag="${1:-}"
dest="$HOME/Applications/Council.AppImage"
mkdir -p "$HOME/Applications" "$HOME/.local/share/applications" "$HOME/.local/share/icons/hicolor/128x128/apps"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
gh release download ${tag:+"$tag"} --repo "$repo" --pattern '*.AppImage' --dir "$tmp"
app="$(find "$tmp" -name '*.AppImage' | head -n1)"
[ -n "$app" ] || { echo "no AppImage in the release" >&2; exit 1; }
chmod +x "$app"
mv -f "$app" "$dest"

# The icon comes from inside the AppImage.
(cd "$tmp" && "$dest" --appimage-extract >/dev/null 2>&1 || true)
icon="$(find "$tmp/squashfs-root/usr/share/icons" -path '*128x128/apps/*.png' 2>/dev/null | head -n1)"
if [ -n "$icon" ]; then cp -fL "$icon" "$HOME/.local/share/icons/hicolor/128x128/apps/council.png"; fi

cat > "$HOME/.local/share/applications/council.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Council
Comment=Claude and ChatGPT together, locally
Exec=$dest
Icon=council
Terminal=false
Categories=Utility;Development;
StartupWMClass=council
EOF
command -v update-desktop-database >/dev/null && update-desktop-database "$HOME/.local/share/applications" || true
echo "Installed $dest. Open Council from your app menu."
