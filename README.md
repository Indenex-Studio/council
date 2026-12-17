# Council

A Linux desktop app that works like Claude Projects, with ChatGPT beside Claude as an equal. It talks to
models **only** through the official `claude` (Claude Code) and `codex` (Codex CLI) programs, signed in
with your own subscriptions. No API keys, no API credits.

**Council makes no network connections of its own.** No telemetry, analytics, crash reports or update
checks. The only traffic comes from `claude` and `codex`, plus `git` and `gh` when you turn on GitHub
features.

Status: milestone 4 of 8 (artifacts with a sandboxed preview). See [docs/PLAN.md](docs/PLAN.md).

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
(cd src-tauri && cargo test real_chat -- --ignored --nocapture)  # real Ask + one group round (a few short prompts)
npx vitest run
./scripts/sandbox-selftest.sh   # artifact sandbox, inside the real app window (needs a desktop session)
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

## Ask and group chat

* **Ask** sends one prompt to every chosen seat at once. Each model sees only your prompts and its own
  answers, and runs with no tools and no file access, in an empty folder Council owns. For Codex that
  means `--ignore-user-config`, web search off, and its built-in connector/shell/browser features
  switched off (see `docs/cli-notes.md`, finding 10).
* **Start group chat** lets them see and answer each other. Each turn gets the whole labelled
  conversation (trimmed past about 60,000 characters, keeping your first message). Round, Auto rounds
  (1–5), Stop and Summarize are in the bar below the timeline. Nothing runs without a limit, and the
  first error stops the round.
* Claude chat sessions live in the account's own folder (`~/.claude*/projects/…council-data-seats…`) and
  Codex threads in `~/.codex/sessions`, as for any CLI session.

## Artifacts

Pages, documents, code, SVG, Mermaid diagrams and CSV tables, each with every version kept. Use
**Open as artifact** on any reply (pick a code block, or the whole reply), or **Artifacts → New**.
The preview pane has a version picker, a diff between versions, Edit (saves a new version), Ask to
change… (the model that made it updates it), Copy, Download, Open (in your browser) and a pop-out window.

**The artifact sandbox.** HTML and Mermaid artifacts run in an iframe with `sandbox="allow-scripts"` and
no same-origin access, served from Council's own `council-artifact://` scheme with a policy that allows
no network at all. An artifact's scripts can draw and animate, but can't reach the internet, the app,
Tauri IPC, the CLIs or your files. `scripts/sandbox-selftest.sh` proves this in the real app window (see
`docs/PLAN.md` §8).

## Where data lives

* `~/.local/share/council/` (mode 0700): `council.db` (SQLite), `artifacts/<id>/v<n>.<ext>`, `projects/`, and `seats/` (one empty working folder per chat seat).
* `~/.config/council/settings.toml` (mode 0700 folder).
* `$XDG_RUNTIME_DIR/council/` (mode 0700): empty temp folders for setup checks.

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
| `tokio-util` | Cancellation tokens for Stop |
| `libc` | Ending a CLI's whole process group on Stop |
| `similar` | Diffs between artifact versions |
| `tauri-plugin-dialog` | The Save dialog for Download (only `dialog:allow-save` is granted) |
| `tempfile` (tests only) | Temp folders in tests |

npm packages:

| Package | Why |
|---|---|
| `svelte`, `@sveltejs/vite-plugin-svelte` | UI components |
| `vite` | Build the front end into `dist/` |
| `typescript`, `svelte-check`, `@tsconfig/svelte` | Type checking |
| `@tauri-apps/api` | Calling the Rust commands |
| `@tauri-apps/cli` | `tauri build` |
| `markdown-it` | Rendering model replies as Markdown (raw HTML off) |
| `dompurify` | Sanitizing rendered replies before they reach the page |
| `highlight.js` | Syntax highlighting in code artifacts (bundled, common languages) |
| `mermaid` | Drawing Mermaid diagrams; inlined into the sandboxed preview, never loaded from the web |
| `@tauri-apps/plugin-dialog` | Opening the Save dialog |
| `vitest`, `jsdom` | Front-end unit tests (sanitizer, CSV) |

No crate or package makes network calls at run time. There is no HTTP client in the app.
