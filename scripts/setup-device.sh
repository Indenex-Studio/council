#!/usr/bin/env bash
# Set up another Linux computer (a laptop) so Council on your main computer can run workers and control the
# CI runners there (Settings → Devices). Run it ON THE LAPTOP, as yourself (not root); it asks for sudo.
#
#   curl -fsSL https://raw.githubusercontent.com/Indenex/council/main/scripts/setup-device.sh -o setup-device.sh
#   bash setup-device.sh                 # Tailscale SSH, Council, the runner rule
#   bash setup-device.sh --runners       # …and install the Hearthwood CI runners (tools/laptop-runners.sh)
#   bash setup-device.sh --check-isolation  # check /usr/bin/bwrap and the installed Council helper
#   bash setup-device.sh --check-worker-host  # before upgrading, independent of the installed client
#   bash setup-device.sh --clis          # …and install the claude and codex CLIs (to run workers there)
#
# It never signs in for you: Tailscale, GitHub and the CLIs each show you their own sign-in.
# Safe to run again: each step skips what's already done.
set -euo pipefail

# Check the exact binary used by Council before sudo or any setup changes.
# Backports can provide these features independently of the version string.
require_bubblewrap() {
  local options
  if options="$(/usr/bin/bwrap --help 2>/dev/null)" &&
     [[ $options =~ [[:space:]]--bind-fd[[:space:]] &&
        $options =~ [[:space:]]--perms[[:space:]] &&
        $options =~ [[:space:]]--tmpfs[[:space:]] ]]; then
    return 0
  fi
  cat >&2 <<'PREREQUISITE'
Council requires /usr/bin/bwrap with --bind-fd, --perms and --tmpfs.
Install Bubblewrap 0.10.0 or newer or a compatible signed backport.
On Debian or Ubuntu run sudo apt-get install bubblewrap.
On Fedora run sudo dnf install bubblewrap (sudo dnf upgrade bubblewrap if already installed).
If your distribution only offers an incompatible version, use its signed
backports or upgrade to a supported OS release, then rerun setup-device.sh.
PREREQUISITE
  return 1
}

# With pipefail, a helper that prints a success response and then fails is
# still a failure. Slurp the entire stream before accepting exactly one object.
check_device_isolation() {
  "$HOME/.local/bin/council" node <<<'{"op":"hello"}' 2>/dev/null |
    jq -ces 'select(length == 1) | .[0] | select(.ok == true and .worker_isolation == true)' 2>/dev/null || {
      echo "Worker isolation failed. Check jq, update Council and run bash setup-device.sh --check-isolation again. If namespaces are blocked, use a host that supports unprivileged Bubblewrap." >&2
      return 1
    }
}

# Standalone migration check for old clients. No Council, sudo, device or
# network access. Exercise the worker mounts in the caller's actual environment.
if [[ $# == 1 && $1 == --check-worker-host ]]; then
  require_bubblewrap
  home="$(realpath -e -- "$HOME")"
  exec {cwd_fd}<"$home"
  if ! result="$(/usr/bin/bwrap --die-with-parent --dev-bind / / --bind-fd "$cwd_fd" "$home" \
      --perms 0700 --tmpfs /var/tmp --chdir "$home" --setenv TMPDIR /var/tmp \
      --setenv TMP /var/tmp --setenv TEMP /var/tmp -- /usr/bin/mktemp --tmpdir council-probe.XXXXXXXXXX 2>/dev/null)" ||
      [[ ! $result =~ ^/var/tmp/council-probe\.[[:alnum:]]{10}$ ]]; then
    echo "Worker isolation failed. Check /usr/bin/mktemp and /var/tmp. If unprivileged namespaces are blocked, use a supported host before upgrading." >&2
    exit 1
  fi
  echo "Worker isolation passed in this environment."
  exit 0
fi

if [[ $# == 1 && $1 == --check-isolation ]]; then
  require_bubblewrap
  check_device_isolation >/dev/null
  exit 0
fi

RUNNERS=0; CLIS=0
for a in "$@"; do
  case "$a" in
    --runners) RUNNERS=1 ;;
    --clis) CLIS=1 ;;
    -h|--help) sed -n 2,11p "$0"; exit 0 ;;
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
require_bubblewrap
sudo -v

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
need=(); for c in curl git jq; do command -v $c >/dev/null || need+=($c); done
[ ${#need[@]} -eq 0 ] || pkg_install "${need[@]}" -- "${need[@]}"
ok "curl, git, jq"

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
  tmp="$(mktemp -d)"
  curl -fsSL --retry 3 -o "$tmp/council" https://github.com/Indenex/council/releases/latest/download/council-linux-x86_64
  chmod +x "$tmp/council"; mv -f "$tmp/council" "$APP/council"; rm -rf "$tmp"
  curl -fsSL --retry 3 -o "$HOME/.local/share/icons/hicolor/128x128/apps/council.png" --create-dirs \
    https://github.com/Indenex/council/releases/latest/download/council.png || true
fi
ln -sf "$APP/council" "$HOME/.local/bin/council"
cat > "$HOME/.local/share/applications/council.desktop" <<DESK
[Desktop Entry]
Type=Application
Name=Council
Comment=Claude and ChatGPT together, locally
Exec=$APP/council
Icon=council
Terminal=false
Categories=Utility;Development;
StartupWMClass=council
DESK
hello="$(check_device_isolation)"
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
