#!/usr/bin/env bash
# Install (or reinstall) the latest Council release for this user. Run it inside the distrobox that has
# claude, codex, git and gh (Council runs there, using the box's WebKit):
#   scripts/install.sh            # latest release
#   scripts/install.sh v0.1.3     # a specific one
# Only signed releases: the "edge" builds of main have no signature and are refused.
# It installs ~/.local/share/council/app/council and an app-menu entry that starts it in this box.
# If any step fails, the Council that was there stays, with its menu entry.
# After this, Council updates itself; you don't need to run this again.
set -euo pipefail
umask 022
export LC_ALL=C
repo="Indenex/council"
tag="${1:-}"
box="${CONTAINER_ID:-}"
[ -n "$box" ] || { echo "Run this inside your distrobox (distrobox enter <name>)." >&2; exit 1; }
# Podman's names; as in src-tauri/src/shortcut/mod.rs.
[[ "$box" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]] || { echo "This isn't a distrobox name: $box" >&2; exit 1; }
case "$HOME" in *[[:cntrl:]]*) echo "A menu entry can't hold the path of your home folder." >&2; exit 1 ;; /*) ;; *) echo "HOME isn't a full path." >&2; exit 1 ;; esac
dir="$HOME/.local/share/council/app"
apps="$HOME/.local/share/applications"
icons="$HOME/.local/share/icons/hicolor/128x128/apps"
# The release's own signature, made with the key that the app's update check trusts
# (src-tauri/tauri.conf.json). Minisign: Ed25519 over the file's BLAKE2b hash.
verify() {  # verify <file> <signature>
  local key="RWSCUtFmekzzTVlcOa4WTdqUWV7foVHydPeBsZ+/mcslOdqVEuEaY6Wy" work="$1.check"
  command -v openssl >/dev/null || { echo "openssl is missing: it checks the download. Install it, then run this again." >&2; return 1; }
  [ -f "$2" ] || { echo "This build isn't signed (edge builds never are), so nothing was installed." >&2; return 1; }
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
  local LC_ALL=C  # or A-Z would cover letters like é
  case "$1" in *[!A-Za-z0-9/._+,:@=-]*) printf '"%s"' "$(printf '%s' "$1" | sed -e 's/[\\"`$]/\\&/g' -e 's/\\/\\\\/g' -e 's/%/%%/g')" ;; *) printf '%s' "$1" ;; esac
}
page() {  # page <Exec line> [<more lines>]: the menu entry as Council writes it (src-tauri/src/shortcut/mod.rs)
  printf '%s\n' '[Desktop Entry]' 'Type=Application' 'Name=Council' 'Comment=Claude and ChatGPT together, locally' "Exec=$1" \
    'Icon=council' 'Terminal=false' 'Categories=Utility;Development;' 'StartupWMClass=council' "${@:2}"
}
# An ordinary file of yours that isn't locked and has no second name somewhere else.
replaceable() { [ -O "$1" ] && [ -n "$(find "$1" -maxdepth 0 -type f -links 1 -perm -200 2>/dev/null)" ]; }

# The spellings of the home folder that an entry may hold. On Bazzite /home is a link to /var/home, and $HOME is
# either one. The other one counts when it is the same folder here, or isn't in this box at all.
homes() {
  local real other; real="$(cd "$HOME" && pwd -P)"
  printf '%s\0' "$HOME" "$real"
  for other in "$HOME" "$real"; do
    case "$other" in
      */var/home/*) other="${other/"/var/home/"//home/}" ;;
      */home/*) other="${other/"/home/"//var/home/}" ;;
      *) continue ;;
    esac
    if [ "$other" -ef "$HOME" ]; then printf '%s\0' "$other"
    elif [ ! -e "$other" ] && [ ! -L "$other" ]; then case "$other" in /home/*|/var/home/*) printf '%s\0' "$other" ;; esac; fi
  done
}
# Whether the menu entry is, to the letter, one that Council wrote for this home folder, in any version and
# for any box.
stock() {
  local entry="$1" bx home app exec homes
  mapfile -d '' homes < <(homes)
  replaceable "$entry" || return 1
  bx="$(sed -n -e 's/^Exec=distrobox enter \([A-Za-z0-9][A-Za-z0-9_.-]*\) -- .*/\1/p' \
    -e 's/^Exec=.* --box \([A-Za-z0-9][A-Za-z0-9_.-]*\) --app .*/\1/p' "$entry" | head -n 1)"
  for home in "${homes[@]}"; do
    app="$home/.local/share/council/app/council"
    # An AppImage (v0.1.0 to v0.1.2), and the app without a distrobox (setup-device.sh). Up to v0.1.69 paths had no quotes.
    for exec in "$home/Applications/Council.AppImage" "$app" "$(exec_arg "$app")"; do
      page "$exec" | cmp -s - "$entry" && return 0
    done
    [ -n "$bx" ] || continue
    for exec in "$app" "$(exec_arg "$app")"; do
      page "distrobox enter $bx -- $exec" | cmp -s - "$entry" && return 0
    done
    launched "$app" "$bx" | cmp -s - "$entry" && return 0
  done
  return 1
}
# The entry that starts Council through its launcher (docs/startup-packaging.md).
launched() {  # launched <app> <box>
  local app; app="$(exec_arg "$1")"
  page "/usr/bin/python3 $(exec_arg "$1-launcher.py") --box $2 --app $app" \
    'Actions=direct;' '' '[Desktop Action direct]' 'Name=Open without startup checks' "Exec=distrobox enter $2 -- $app"
}

mkdir -p "$dir" "$apps" "$icons"
app="$dir/council"
entry="$apps/council.desktop"
appimage="$HOME/Applications/Council.AppImage"

# What an installation changes together: the app, its launcher pair and the menu entry.
parts=("$app" "$dir/council-launcher.py" "$dir/council-startup-dialog.py" "$entry")

there() { [ -e "$1" ] || [ -L "$1" ]; }
same() {  # same <file> <its copy>
  if [ -d "$1" ] && [ -d "$2" ]; then return 0  # nothing here replaces a folder
  elif [ -L "$1" ] || [ -L "$2" ]; then [ -L "$1" ] && [ -L "$2" ] && [ "$(readlink "$1")" = "$(readlink "$2")" ]
  else [ "$(stat -c %a "$1" 2>/dev/null)" = "$(stat -c %a "$2" 2>/dev/null)" ] && cmp -s "$1" "$2"; fi
}
# Put every part back that isn't as it was. A part that was missing goes again.
restore() {
  local n part copy next ok=0
  for n in "${!parts[@]}"; do
    part="${parts[n]}" copy="$tmp/previous/$n"
    if ! there "$copy"; then rm -f "$part" || ok=1; continue; fi
    ! same "$part" "$copy" || continue
    # In one step here too, from a copy in the same folder.
    next="$(mktemp "$(dirname "$part")/.council.XXXXXX")" && cp -aT --remove-destination "$copy" "$next" && mv -fT "$next" "$part" ||
      { rm -f "$next"; ok=1; }
  done
  return $ok
}
tmp="" new_entry="" state=before
finish() {
  local code=$?
  trap '' INT TERM HUP
  if [ $state = replaced ]; then
    if ! restore; then echo "The installation failed, and so did putting everything back. What was there is in $tmp/previous" >&2; exit "$code"
    elif there "$app"; then echo "The installation failed. The Council that was there is back." >&2
    else echo "The installation failed, so Council wasn't installed." >&2; fi
  fi
  rm -rf "$tmp" "$new_entry"
  exit "$code"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP
# Beside what they replace, so that each replacement is a single step.
tmp="$(mktemp -d "$dir/.install.XXXXXX")"
new_entry="$(mktemp "$apps/.council.XXXXXX")"
gh release download ${tag:+"$tag"} --repo "$repo" --pattern 'council-linux-x86_64' --pattern 'council-linux-x86_64.sig' --pattern 'council.png' --dir "$tmp"
verify "$tmp/council-linux-x86_64" "$tmp/council-linux-x86_64.sig"
chmod 755 "$tmp/council-linux-x86_64"
mkdir "$tmp/previous"
for n in "${!parts[@]}"; do
  ! there "${parts[n]}" || cp -aT "${parts[n]}" "$tmp/previous/$n"
done
state=replaced
mv -fT "$tmp/council-linux-x86_64" "$app"

# Council writes its own menu entry (docs/startup-packaging.md). Versions up to v0.1.69 don't know the
# command and would open their window instead, so look before running it.
if grep -qaF council-shortcut-v1 "$app"; then
  "$app" shortcut --box "$box"
elif { [ ! -e "$entry" ] && [ ! -L "$entry" ]; } || stock "$entry"; then
  # Also in place of an entry that uses the launcher: such a version doesn't look after the launcher's files. A
  # later version moves the entry back when it opens.
  page "distrobox enter $box -- $(exec_arg "$app")" > "$new_entry"
  chmod 644 "$new_entry"
  mv -fT "$new_entry" "$entry"
else
  echo "Kept the menu entry that is there: $entry"
fi
state=done

if [ -f "$tmp/council.png" ]; then chmod 644 "$tmp/council.png"; mv -fT "$tmp/council.png" "$icons/council.png" || true; fi

# The first releases were AppImages. Yours or a script's shortcut may still start that copy, in ways that can't be
# seen from here, so it stays.
[ ! -e "$appimage" ] || echo "The old $appimage is still there. Delete it if nothing of yours starts it."
command -v update-desktop-database >/dev/null && update-desktop-database "$apps" 2>/dev/null || true
echo "Installed $app (runs in distrobox \"$box\"). Open Council from your app menu."
