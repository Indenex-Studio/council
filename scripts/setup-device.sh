#!/usr/bin/env bash
# Set up another Linux computer (a laptop) so Council on your main computer can run workers and control the
# CI runners there (Settings → Devices). Run it ON THE LAPTOP, as yourself (not root); it asks for sudo.
#
#   curl -fsSL https://raw.githubusercontent.com/Indenex/council/main/scripts/setup-device.sh -o setup-device.sh
#   bash setup-device.sh                 # Tailscale SSH, Council, the runner rule
#   bash setup-device.sh --runners       # …and install the Hearthwood CI runners (tools/laptop-runners.sh)
#   bash setup-device.sh --clis          # …and install the claude and codex CLIs (to run workers there)
#
# It never signs in for you: Tailscale, GitHub and the CLIs each show you their own sign-in.
# Safe to run again: each step skips what's already done.
set -euo pipefail

RUNNERS=0; CLIS=0
for a in "$@"; do
  case "$a" in
    --runners) RUNNERS=1 ;;
    --clis) CLIS=1 ;;
    -h|--help) sed -n 2,10p "$0"; exit 0 ;;
    *) echo "Unknown option $a (--runners, --clis)" >&2; exit 1 ;;
  esac
done
# Runner services Council may start and stop here: the desktop's and the laptop script's names.
read -ra PATTERNS <<< "${COUNCIL_RUNNER_UNITS:-actions.runner.* hearthwood-* *-laptop-*}"
HW_REPO="Indenex-Studio/Hearthwood"
HW_DIR="${HW_DIR:-$HOME/Hearthwood}"

say() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }
ok() { printf '    \033[32m✓\033[0m %s\n' "$*"; }
die() { printf '\033[31mError:\033[0m %s\n' "$*" >&2; exit 1; }
ask() { local r; read -rp "    $1 [Y/n] " r; [ -z "$r" ] || [ "${r,,}" = y ]; }

[ "$(id -u)" != 0 ] || die "run this as your normal user, not root. It asks for sudo itself."
[ "$(uname -m)" = x86_64 ] || die "Council is built for x86_64 only."
[ -z "${CONTAINER_ID:-}" ] || die "run this on the laptop itself, not inside a distrobox/toolbox."
command -v sudo >/dev/null || die "sudo is missing."
if command -v apt-get >/dev/null; then PM=apt; elif command -v dnf >/dev/null; then PM=dnf; elif command -v rpm-ostree >/dev/null; then PM=ostree; else PM=none; fi
sudo -v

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

pkg_install() {  # pkg_install <apt names> -- <dnf names>
  local apt=() dnf=() side=apt
  for p in "$@"; do if [ "$p" = -- ]; then side=dnf; elif [ $side = apt ]; then apt+=("$p"); else dnf+=("$p"); fi; done
  case $PM in
    apt) sudo DEBIAN_FRONTEND=noninteractive apt-get update -qq && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq "${apt[@]}" ;;
    dnf) sudo dnf install -y -q "${dnf[@]}" ;;
    ostree) die "this is an immutable system (rpm-ostree). Layer these yourself, reboot, and run this again: ${dnf[*]}" ;;
    *) die "install these yourself, then run this again: ${apt[*]}" ;;
  esac
}

# ---- 1. Basics -----------------------------------------------------------------------------------------------------------
say "1/5 Basic tools"
need=(); for c in curl git jq openssl; do command -v $c >/dev/null || need+=($c); done
[ ${#need[@]} -eq 0 ] || pkg_install "${need[@]}" -- "${need[@]}"
ok "curl, git, jq, openssl"

# ---- 2. Tailscale SSH ----------------------------------------------------------------------------------------------------
say "2/5 Tailscale SSH (how the desktop reaches this computer)"
if ! command -v tailscale >/dev/null; then
  echo "    Tailscale isn't installed. This runs Tailscale's official installer (https://tailscale.com/install.sh)."
  ask "Install Tailscale now?" || die "install Tailscale yourself, then run this again."
  curl -fsSL https://tailscale.com/install.sh | sh
fi
sudo systemctl enable --now tailscaled >/dev/null 2>&1 || true
if tailscale status --json 2>/dev/null | jq -e '.BackendState == "Running"' >/dev/null; then
  sudo tailscale set --ssh
  ok "Tailscale is up; SSH is on"
else
  echo "    Turning on Tailscale with SSH. If it prints a link, open it and sign in with the same account as the desktop."
  sudo tailscale up --ssh
fi
TS_NAME="$(tailscale status --json 2>/dev/null | jq -r '.Self.DNSName // ""' | sed 's/\.$//')"
ok "This computer on your tailnet: ${TS_NAME:-$(hostname -s)}"

# ---- 3. Council --------------------------------------------------------------------------------------------------------
say "3/5 Council (the desktop runs its 'council node' helper here)"
# Its system libraries (the app uses WebKitGTK; the helper loads them too).
libs="$(ldconfig -p 2>/dev/null || /sbin/ldconfig -p 2>/dev/null || true)"
if ! grep -q 'libwebkit2gtk-4.1.so.0' <<<"$libs" || ! grep -q 'libvulkan.so.1' <<<"$libs"; then
  pkg_install libwebkit2gtk-4.1-0 libvulkan1 -- webkit2gtk4.1 vulkan-loader
fi
APP="$HOME/.local/share/council/app"
mkdir -p "$APP" "$HOME/.local/bin" "$HOME/.local/share/applications"
if [ ! -x "$APP/council" ]; then
  tmp="$(mktemp -d "$APP/.install.XXXXXX")"
  trap 'rm -rf "$tmp"' EXIT
  for f in council-linux-x86_64 council-linux-x86_64.sig; do
    curl -fsSL --retry 3 -o "$tmp/$f" "https://github.com/Indenex/council/releases/latest/download/$f"
  done
  verify "$tmp/council-linux-x86_64" "$tmp/council-linux-x86_64.sig"
  chmod +x "$tmp/council-linux-x86_64"; mv -fT "$tmp/council-linux-x86_64" "$APP/council"; rm -rf "$tmp"
  curl -fsSL --retry 3 -o "$HOME/.local/share/icons/hicolor/128x128/apps/council.png" --create-dirs \
    https://github.com/Indenex/council/releases/latest/download/council.png || true
fi
ln -sf "$APP/council" "$HOME/.local/bin/council"
# An entry that is there stays: it is this one, your own, or one that starts Council in a distrobox. Two are
# replaced: the one that versions up to v0.1.69 wrote, whose path had no quotes, and the start of one that an
# interrupted setup left, which starts nothing.
entry="$HOME/.local/share/applications/council.desktop"
broken() {
  replaceable "$entry" || return 1
  cmp -s <(page "$APP/council") "$entry" && [ "$(exec_arg "$APP/council")" != "$APP/council" ] && return 0
  # Cut off before its Exec line ended.
  [ "$(wc -l < "$entry")" -lt 5 ] || return 1
  local exec size; size="$(stat -c %s "$entry")"
  [ "$size" != 0 ] || return 0
  for exec in "$APP/council" "$(exec_arg "$APP/council")"; do
    cmp -s -n "$size" <(page "$exec") "$entry" && return 0
  done
  return 1
}
if { [ ! -e "$entry" ] && [ ! -L "$entry" ]; } || broken; then
  # Written beside it and moved there in one step, so it is never half an entry.
  new_entry="$(mktemp "$HOME/.local/share/applications/.council.XXXXXX")"
  trap 'rm -f "$new_entry"' EXIT
  page "$(exec_arg "$APP/council")" > "$new_entry"
  chmod 644 "$new_entry"
  mv -fT "$new_entry" "$entry"
fi
hello="$(echo '{"op":"hello"}' | "$HOME/.local/bin/council" node 2>&1 || true)"
echo "$hello" | jq -e .ok >/dev/null 2>&1 || die "Council's helper didn't start here: $hello"
ok "Council $(echo "$hello" | jq -r .version) at ~/.local/bin/council (it updates itself when you open it)"

# ---- 4. Runner rule ----------------------------------------------------------------------------------------------------
say "4/5 Let Council start and stop the runner services (no password, nothing else)"
RULE=/etc/polkit-1/rules.d/50-council-runners.rules
res=""
for p in "${PATTERNS[@]}"; do
  base="${p%.service}"; re="${base//./\\.}"; re="${re//\*/[A-Za-z0-9@._-]*}"
  res="${res:+$res, }/^$re\\.service\$/"
done
rule="// Council: let $USER start and stop the CI runner services (and nothing else) without a password.
polkit.addRule(function(action, subject) {
  if (action.id == \"org.freedesktop.systemd1.manage-units\" && subject.user == \"$USER\") {
    var unit = action.lookup(\"unit\") || \"\";
    var verb = action.lookup(\"verb\");
    var runner = [$res].some(function (re) { return re.test(unit); });
    if (runner && (verb == \"start\" || verb == \"stop\" || verb == \"restart\")) {
      return polkit.Result.YES;
    }
  }
});"
if [ -f "$RULE" ] && [ "$(sudo cat "$RULE")" = "$rule" ]; then ok "rule already in place"; else
  echo "$rule" | sudo tee "$RULE" >/dev/null && sudo chmod 644 "$RULE"
  ok "wrote $RULE (services: ${PATTERNS[*]})"
fi

# ---- 5. Optional: CLIs and runners ---------------------------------------------------------------------------------------
say "5/5 Extras"
if [ $CLIS = 1 ]; then
  if command -v claude >/dev/null || [ -x "$HOME/.local/bin/claude" ]; then ok "claude is installed"; else
    echo "    Installing Claude Code with its official installer (https://claude.ai/install.sh)."
    curl -fsSL https://claude.ai/install.sh | bash
  fi
  if command -v codex >/dev/null; then ok "codex is installed"; else
    command -v npm >/dev/null || pkg_install nodejs npm -- nodejs npm
    mkdir -p "$HOME/.local/npm"; npm config set prefix "$HOME/.local/npm"
    npm install -g -s @openai/codex && ln -sf "$HOME/.local/npm/bin/codex" "$HOME/.local/bin/codex"
  fi
  command -v gh >/dev/null || pkg_install gh -- gh
  echo "    Sign in yourself (each opens its own login): claude   ·   codex login   ·   gh auth login"
else
  echo "    (Workers on this computer need the claude/codex CLIs: run again with --clis.)"
fi
if [ $RUNNERS = 1 ]; then
  command -v gh >/dev/null || pkg_install gh -- gh
  gh auth status >/dev/null 2>&1 || { echo "    Sign in to GitHub (needed to fetch the private Hearthwood repo):"; gh auth login; }
  if [ -d "$HW_DIR/.git" ]; then git -C "$HW_DIR" pull -q --ff-only || true; else gh repo clone "$HW_REPO" "$HW_DIR" -- -q --filter=blob:none; fi
  echo "    Starting Hearthwood's runner setup (it asks for a registration token from GitHub's runner page):"
  if command -v apt-get >/dev/null; then
    # Ubuntu/Debian: root Podman CPU runners (<host>-laptop-N) and host GPU runners.
    bash "$HW_DIR/tools/laptop-runners.sh" setup
  elif command -v podman >/dev/null; then
    # Bazzite/Fedora and others with rootless Podman: the desktop script's laptop profile, user services
    # hearthwood-l1, hearthwood-l2 and the render runner hearthwood-render-l (skip it with NO_RENDER=1).
    bash "$HW_DIR/pm/hearthwood-desktop-runners.sh" laptop
  else
    die "the Hearthwood runners need apt (Ubuntu/Debian) or Podman. Install podman, then run this again."
  fi
fi

cat <<EOF

$(printf '\033[1m')All set on this computer.$(printf '\033[0m') Now on the desktop, in Council → Settings → Devices:
  1. Add device:   Name: laptop   SSH address: ${TS_NAME:-$(hostname -s)}
  2. Council there:  ~/.local/bin/council        then press Check (should say ✓ Connected) and Save devices.
  3. Runners → Runner services: make it  actions.runner.*, hearthwood-*, *-laptop-*  (covers the laptop's names), and Save.
The laptop's runners then show up under Runners, with Stop all / Start all / Move runners here.
EOF
