#!/usr/bin/env bash
# Control: the smallest installer that passes the packaging scenarios. Not for users: `test_suite.py` breaks it to
# show that each check bites. The signature check is the one of scripts/install.sh.
set -euo pipefail
umask 022
app="$HOME/.local/share/council/app/council"
entry="$HOME/.local/share/applications/council.desktop"
here="PACKAGE"
verify() {
  local key="replaced by each run" work="$1.check"
  [ -f "$2" ] || return 1
  mkdir -p "$work"
  base64 -d "$2" | sed -n 2p | base64 -d > "$work/sig"
  base64 -d <<<"$key" > "$work/key"
  { printf '\x30\x2a\x30\x05\x06\x03\x2b\x65\x70\x03\x21\x00'; tail -c 32 "$work/key"; } > "$work/pub"
  tail -c 64 "$work/sig" > "$work/raw"
  openssl dgst -blake2b512 -binary "$1" > "$work/hash"
  openssl pkeyutl -verify -pubin -keyform DER -inkey "$work/pub" -rawin -in "$work/hash" -sigfile "$work/raw" >/dev/null 2>&1
}
page() {
  printf '%s\n' '[Desktop Entry]' 'Type=Application' 'Name=Council' 'Comment=Claude and ChatGPT together, locally' "Exec=$1" \
    'Icon=council' 'Terminal=false' 'Categories=Utility;Development;' 'StartupWMClass=council'
}
mkdir -p "${app%/*}" "${entry%/*}"
tmp="$(mktemp -d "${app%/*}/.install.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
gh release download --repo x/y --pattern 'council-linux-x86_64' --pattern 'council-linux-x86_64.sig' --dir "$tmp"
verify "$tmp/council-linux-x86_64" "$tmp/council-linux-x86_64.sig" || { echo "bad signature" >&2; exit 1; }
chmod 755 "$tmp/council-linux-x86_64"
mv -fT "$tmp/council-linux-x86_64" "$app"
new="/usr/bin/python3 ${app%/*}/council-launcher.py --box $CONTAINER_ID --app $app"
if [ ! -e "$entry" ] || page "distrobox enter $CONTAINER_ID -- $app" | cmp -s - "$entry" || page "$new" | cmp -s - "$entry"; then
  for name in council-startup-dialog.py council-launcher.py; do
    cp "$here/scripts/$name" "$tmp/$name"
    chmod 755 "$tmp/$name"
    mv -fT "$tmp/$name" "${app%/*}/$name"
  done
  page "$new" > "$tmp/entry"
  mv -fT "$tmp/entry" "$entry"
fi
