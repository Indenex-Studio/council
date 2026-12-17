# Council

A Linux desktop app that works like Claude Projects, with ChatGPT beside Claude as an equal. It talks to
models **only** through the official `claude` (Claude Code) and `codex` (Codex CLI) programs, signed in
with your own subscriptions. No API keys, no API credits.

**Council makes no network connections of its own.** No telemetry, analytics, crash reports or update
checks. The only traffic comes from `claude` and `codex`, plus `git` and `gh` when you turn on GitHub
features.

Status: milestone 2 of 8 (app shell, Settings, Check setup). See [docs/PLAN.md](docs/PLAN.md).

## Building on Bazzite

Bazzite's host is immutable, so build inside a distrobox. The app itself runs on the host (it is not a
Flatpak, so it can start the host's `claude`, `codex`, `git` and `gh`).

```bash
distrobox create --name council-build --image docker.io/library/ubuntu:24.04
distrobox enter council-build
sudo apt-get update
sudo apt-get install -y build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev \
  libsoup-3.0-dev libjavascriptcoregtk-4.1-dev librsvg2-dev libayatana-appindicator3-dev \
  libssl-dev libxdo-dev file
# Rust (rustup) and Node 22+ must be available in the box (both can live in ~/.cargo, ~/.local).
npm ci
npx tauri build --debug --no-bundle     # → src-tauri/target/debug/council
```

Run tests:

```bash
(cd src-tauri && cargo test)                                   # unit tests, no network
(cd src-tauri && cargo test real_setup -- --ignored --nocapture) # real CLIs: one tiny prompt per account
npx svelte-check --tsconfig ./tsconfig.json
```

UI-only work in a normal browser: `npx vite`. Outside Tauri, the front end uses a built-in mock of the
Rust side (`src/lib/devmock.ts`, excluded from production builds).

## Accounts

Each account is one CLI config folder:

* Claude: the default (`~/.claude`) or any folder selected with `CLAUDE_CONFIG_DIR`. To add a second
  Claude account, sign in once in a terminal: `CLAUDE_CONFIG_DIR=~/.claude-new claude`, then add
  `~/.claude-new` in Settings → Accounts.
* ChatGPT: the default `~/.codex`, or another `CODEX_HOME` folder (`CODEX_HOME=~/.codex-2 codex login`).

Leave the folder empty for the default account. (Council then *unsets* the variable: pointing
`CLAUDE_CONFIG_DIR` at `~/.claude` breaks the default account.) Council never reads the credential files
in these folders; it only runs `claude auth status` and `codex login status`, and never signs you in.

## Where data lives

* `~/.local/share/council/` (mode 0700): `council.db` (SQLite) and `projects/`.
* `~/.config/council/settings.toml` (mode 0700 folder).
* `$XDG_RUNTIME_DIR/council/` (mode 0700): empty temp folders for chat seats and checks.

## Dependencies

Rust crates:

| Crate | Why |
|---|---|
| `tauri`, `tauri-build` | Desktop window and IPC (no plugins, no updater) |
| `serde`, `serde_json` | Settings, IPC and the CLIs' JSON events |
| `rusqlite` (bundled SQLite) | Local database |
| `tokio` | Running the CLIs as child processes and reading their output |
| `uuid` | Ids |
| `anyhow` | Error handling |
| `dirs` | Finding `~/.local/share`, `~/.config` |
| `toml` | `settings.toml`, and `-c key=value` overrides for Codex |
| `tempfile` (tests only) | Temp folders in tests |

npm packages:

| Package | Why |
|---|---|
| `svelte`, `@sveltejs/vite-plugin-svelte` | UI components |
| `vite` | Build the front end into `dist/` |
| `typescript`, `svelte-check`, `@tsconfig/svelte` | Type checking |
| `@tauri-apps/api` | Calling the Rust commands |
| `@tauri-apps/cli` | `tauri build` |
| `vitest` | Front-end unit tests (from milestone 3) |

No crate or package makes network calls at run time. There is no HTTP client in the app.
