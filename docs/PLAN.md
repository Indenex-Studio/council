# Council — plan

Read with [`cli-notes.md`](cli-notes.md); every CLI detail below comes from there.

## 1. Shape of the app

```
┌──────────── Tauri 2 window (CSP: default-src 'self') ───────────────┐
│ Svelte + TS front end  ──invoke/events──▶  Rust core                │
└─────────────────────────────────────────────────────────────────────┘
Rust core
 ├─ store/        SQLite (rusqlite, bundled), migrations, all reads/writes
 ├─ backends/     Backend trait; claude/ (stream-json), codex/ (app-server, exec fallback), fake/
 ├─ sessions/     SessionManager: owns every child process, maps events → status, persists events
 ├─ ask/          parallel seats
 ├─ groupchat/    shared timeline, turn engine, trimming
 ├─ projects/     project CRUD, chat, coordinator, threads, workers, queue, worktrees, github
 ├─ artifacts/    store + versions, `council-artifact://` protocol
 ├─ mcp/          `council mcp` subcommand (stdio MCP server) + app-side Unix-socket listener
 ├─ setup/        "Check setup": find CLIs, versions, sign-in status, tiny test prompt
 └─ commands.rs   the only Tauri commands, each validating its arguments
```

One binary. `council` starts the GUI; `council mcp --session <id>` runs the MCP helper (started by the
CLIs, not by the user).

## 2. Screens

| Screen | Where | Contents |
|---|---|---|
| **Ask** | sidebar top | Seat toggles (each account), prompt box, N side-by-side panels (seat + account badge, streaming state, timer, Stop, Copy, Retry, "Open as artifact" on code blocks), "Start group chat". |
| **Group chat** | replaces Ask panels | One timeline, speaker labels, trim notice, controls: Round, Auto rounds N (1–5), Stop, Summarize (pick model), always-on input. |
| **Project chat** | project → Project chat | Coordinator messages, `ask_user` decision cards, worker notes (collapsed rows), second seat toggle + "both reply", "From issue" button. Header: coordinator backend/account, switch. |
| **Thread** | project → Threads | Header (task, backend+account, status, elapsed, branch/issue/PR, Stop, Resume, Switch account or model), progress checklist, tabs **Timeline** / **Changes**, approval cards, message box. |
| **Files** | project → Files | Drop zone, list, preview in right pane. |
| **Artifacts** | project → Artifacts | Table: title, kind, author (logo + thread), last change. |
| **Right pane** | always | Switch: Workers (live list + queue) / Artifact preview / File preview. Resizable; pop-out window. |
| **Settings** | gear | Accounts (add/name/remove, kind, folder), CLI paths, worker cap, command allowlist, branch patterns, GitHub on/off, notifications, theme. |
| **Check setup** | Settings + first run | Per CLI: path, version. Per account: sign-in status, test prompt result + time. Exact fix-it text ("run `claude` in a terminal"). |
| **Quick switcher** | Ctrl+K | Fuzzy over projects, threads, artifacts. |

Footer: per-account strip (name, Claude/ChatGPT logo, ok / usage limit / signed out, Codex % used).

## 3. Backends

```rust
pub enum BackendKind { Claude, Codex }

pub struct LaunchSpec {
    pub kind: BackendKind,
    pub account: Account,            // folder: Option<PathBuf>; None = default (env var unset)
    pub role: Role,                  // ChatSeat | Coordinator | Worker
    pub profile: PermissionProfile,  // ReadOnly | EditInWorktree | EditAndPush (ignored for ChatSeat)
    pub cwd: PathBuf,
    pub extra_dirs: Vec<PathBuf>,
    pub system_append: Option<String>,
    pub model: Option<String>,
    pub mcp: Option<McpLaunch>,      // helper path + socket + token + tool set
    pub resume: Option<String>,      // session/thread id
    pub allowlist: Vec<String>,      // from Settings
}

pub struct CommandPlan { pub program: PathBuf, pub args: Vec<OsString>, pub env_set: Vec<(String,String)>,
                         pub env_remove: Vec<String>, pub cwd: PathBuf }

#[async_trait]
pub trait Backend: Send + Sync {
    fn plan(&self, spec: &LaunchSpec) -> CommandPlan;          // pure → unit tested exactly
    async fn start(&self, spec: LaunchSpec) -> Result<Box<dyn Session>>;
}

#[async_trait]
pub trait Session: Send {
    fn id(&self) -> Option<&str>;                             // session/thread id once known
    async fn send(&mut self, text: &str) -> Result<()>;        // new turn, or steer if mid-turn
    async fn answer(&mut self, req: &ApprovalId, d: Decision) -> Result<()>;
    async fn interrupt(&mut self) -> Result<()>;               // stop the turn, keep session
    async fn stop(&mut self) -> Result<()>;                    // kill the process
    fn events(&mut self) -> mpsc::Receiver<BackendEvent>;
}

pub enum BackendEvent {
    Started { session_id: String }, TextDelta(String), Message { text: String, final_: bool },
    ToolCall { id, kind: ToolKind /*Command|Read|Edit|Mcp|Other*/, title, input: Value },
    ToolResult { id, output: String, is_error: bool },
    ApprovalNeeded { id: ApprovalId, summary: String, detail: Value },
    Denied { tool: String, input: Value }, Plan(Vec<TodoItem>),
    RateLimit { limited: bool, used_pct: Option<f32>, resets_at: Option<i64> },
    TurnDone { ok: bool, error: Option<BackendError> }, Exited { code: Option<i32> },
}
pub enum BackendError { UsageLimit, NotSignedIn, Other(String) }
```

* **Claude**: one process per session, `--input-format stream-json`, approvals via
  `--permission-prompt-tool stdio`. `send` writes a user line; mid-turn sends are queued by the CLI.
* **Codex**: one `codex app-server --listen stdio://` per session (one thread each — simplest isolation
  of account and cwd). `send` → `turn/start` when idle, `turn/steer` when busy. Fallback `CodexExec`
  (one `codex exec --json` per turn, `exec resume`) when app-server fails to initialize; approvals then
  become Denied + "Re-run with approval".
* **Fake**: reads a recorded JSONL file and replays it (used by the integration test).
* All parsing is in pure functions `parse_line(&str) -> Vec<BackendEvent>` tested against `docs/samples/`.
* Process rules: `std::process::Command` (via `tokio::process`) with argument lists only, `kill_on_drop`,
  own process group so Stop kills children too. Env: `CLAUDE_CONFIG_DIR` / `CODEX_HOME` set or **removed**
  per account. stderr captured to the event log, never treated as an error by itself.

### Status machine (driven only by `BackendEvent`)

```
queued → starting → working ⇄ waiting_for_you
                     │  ↑
                     ↓  │ (send)
                    idle ──(user marks done / coordinator stop)──▶ done
any → failed (TurnDone{ok:false, Other} or unexpected Exited)
any → usage_limit (BackendError::UsageLimit or RateLimit{limited})
any → stopped (user/coordinator Stop)
```
`waiting_for_you` = an open approval or an `ask_user` card from that worker.

## 4. Permission profiles → CLI arguments

| Profile | Claude | Codex (app-server `thread/start`) |
|---|---|---|
| Chat seat | `--tools ""`, cwd = empty temp | `sandbox: read-only`, `approvalPolicy: never`, cwd = empty temp |
| Read only | tools Read/Grep/Glob/Bash; allow Read/Grep/Glob + read-only Bash patterns; prompts → stdio | `read-only`, `on-request` |
| Edit in worktree | + Edit/Write/TodoWrite; allow user allowlist + git status/diff/add/commit; disallow `git push`, curl, wget, WebFetch, WebSearch; cwd = worktree | `workspace-write` rooted at worktree, `config: {sandbox_workspace_write: {network_access: false}}`, `on-request` |
| Edit and push | + `Bash(git push origin <branch>:*)`, `Bash(gh pr:*)` | as above + network for push via approval (`on-request` lets the user approve each push) |

Anything outside the profile → approval card (Claude `can_use_tool`, Codex `requestApproval`).
Never any bypass flag; a unit test asserts no plan contains `dangerously`, `bypass`, `danger-full-access`,
`--approve-for-me`.

## 5. Data model (SQLite, `~/.local/share/council/council.db`)

```sql
accounts(id, kind TEXT CHECK(kind IN('claude','codex')), name, folder NULL, created_at)
settings(key PRIMARY KEY, value JSON)               -- mirror of ~/.config/council/settings.toml
chats(id, project_id NULL, kind TEXT /*ask|group|project*/, title, created_at)
seats(id, chat_id, account_id, backend, label, session_id NULL, role /*seat|coordinator|reviewer*/)
messages(id, chat_id, seat_id NULL, speaker /*user|seat|system|note*/, text, created_at,
         trimmed_from_context BOOL DEFAULT 0)
projects(id, name, instructions, repo_path NULL, github_repo NULL, coordinator_backend,
         coordinator_account_id, default_worker_accounts JSON, coordinator_prompt, created_at)
threads(id, project_id, title, task, backend, account_id, profile, status, session_id NULL,
        worktree_path NULL, branch NULL, base NULL, issue NULL, pr_url NULL,
        started_at, updated_at, last_activity, created_by /*user|coordinator*/)
events(id, owner_kind /*seat|thread|coordinator*/, owner_id, seq, ts, raw JSON, parsed JSON)
approvals(id, thread_id, backend_request_id, summary, detail JSON, state /*open|approved|denied*/, ts)
decisions(id, chat_id, thread_id NULL, question, options JSON, recommended INT, answer NULL, ts)
artifacts(id, project_id NULL, title, kind /*html|md|code|svg|mermaid|csv*/, lang NULL,
          source_kind /*message|thread|user*/, source_id, author_backend, created_at)
artifact_versions(artifact_id, n, path, note, author, created_at, PRIMARY KEY(artifact_id,n))
mcp_tokens(token_hash, owner_kind, owner_id, tools JSON, created_at)   -- in memory only, see §7
```
Files on disk: `~/.local/share/council/projects/<id>/{files,artifacts/<aid>/v<n>.<ext>,scratch/<thread>}`,
worktrees in `projects/<id>/worktrees/<branch>` (setting). Chat-seat temp folders:
`$XDG_RUNTIME_DIR/council/seats/<seat>` (empty, mode 0700).

## 6. Ask and group chat

* Ask: one `Session` per chosen seat, started in parallel; each only sees its own history because each is
  its own CLI session (resume on follow-ups).
* Group chat: **new** sessions per participant (so the transcript is the only context). Each turn sends the
  fixed preamble + labelled transcript. Trimming: drop oldest whole messages until ≤ 60 000 chars, always
  keep the first user prompt; mark trimmed messages and show "Earlier messages trimmed (N)".
* Turn engine: `Round` = each participant once, in seat order, each sees earlier replies of this round.
  `Auto rounds N` clamps to 1..=5. Stop interrupts the current speaker and cancels the rest. Any error
  stops the engine and shows it. No path loops without a counter.
* In a project, group-chat seats get project instructions in the system prompt and the `files/` folder
  read-only.

## 7. MCP helper

```
CLI ──stdio MCP──▶ council mcp ──Unix socket (0600, $XDG_RUNTIME_DIR/council/mcp.sock)──▶ app
```
* App creates the socket at start (dir 0700, socket 0600), never a TCP port.
* Each coordinator/worker launch gets a random 256-bit token (env `COUNCIL_TOKEN`, passed through the CLI's
  MCP config env) bound in memory to `{owner, project, allowed tools}`. The helper sends it with every call;
  the app rejects unknown tokens and tools outside the set. Tokens die with the session.
* Helper is a thin relay: MCP `initialize`/`tools/list`/`tools/call` ↔ JSON lines on the socket. Tool
  schemas live in the app so the list depends on the token (workers don't see `spawn_worker` etc.).

| Tool | Who | Behaviour |
|---|---|---|
| `spawn_worker(title, task, backend, account?, issue?, permission_profile?)` | coordinator | create thread; queue if cap reached; returns `{id, status}` |
| `list_workers()` | coordinator | id, title, status, last activity, branch, issue |
| `read_worker(id, since?)` | coordinator | recent messages + tool-call summary |
| `message_worker(id, text)` | coordinator | send labelled "Coordinator:" |
| `stop_worker(id)` | coordinator | |
| `ask_user(question, options?)` | both | card in project chat (worker: also in thread); blocks until answered, returns pick |
| `create_artifact / update_artifact / list_artifacts / read_artifact` | both | |
| `list_files / read_file(name)` | both | name resolved inside `files/` only |

Worker notes: on `TurnDone`, `Failed`, `ApprovalNeeded`, `usage_limit`, the coordinator session gets a
user-role line `[Council] Thread 3 "Fix login bug" finished: <last message, ≤400 chars>`. User messages in
a thread also send `[Council] The user wrote to thread 3: …`. Notes are batched while the coordinator is
mid-turn.

Concurrency cap (default 3): counted over threads in `starting|working|waiting_for_you`; extra spawns are
`queued` and started FIFO when a slot frees.

## 8. Artifacts and the sandbox

* Versions are immutable files; `update_artifact` writes `v<n+1>`. Diff between versions computed in Rust
  (`similar`) and shown as text.
* Preview by kind: Markdown → `markdown-it` + DOMPurify; code → highlight.js (bundled) with line numbers;
  SVG → `<img src="council-artifact://…">` (never inline); Mermaid → bundled mermaid rendering **inside the
  sandboxed iframe**, not the app DOM; CSV → parsed in Rust, sortable table.
* **HTML**: `<iframe sandbox="allow-scripts" src="council-artifact://<token>/index.html">`.
  - Protocol handler serves only the requested artifact version (token → (artifact, version), random,
    short-lived), with headers
    `Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:`
    and `X-Content-Type-Options: nosniff`.
  - No `allow-same-origin` → opaque origin: no cookies, storage, or access to `window.top`'s DOM.
  - No `allow-top-navigation`, `allow-popups`, `allow-forms`.
  - Tauri IPC is not injected into the iframe (capabilities scoped to the main window's `index.html`
    origin only; the custom scheme is not in any capability's `remote` list).
  - App CSP adds `frame-src council-artifact:`; `connect-src ipc: http://ipc.localhost` only.
* Sandbox test: an HTML artifact that tries `fetch('https://example.com')`, `window.top.document`, and
  `window.__TAURI_INTERNALS__.invoke(...)`, reporting results via `postMessage`; the test asserts all three
  fail (run under `tauri-driver`/WebDriver in CI-less local test, plus Rust tests on the protocol headers).
* "Open in browser" writes a temp file with the same CSP in a `<meta>` tag and opens it with `xdg-open`
  (argument list).

## 9. Git, worktrees, GitHub

* Branch: `claude/<ticket>-<slug>` or `codex/<ticket>-<slug>`; ticket = `<project-short>-<issue>` when an
  issue is set, else `<project-short>-t<thread>`. Slug: lowercase ASCII, `-`, ≤ 40 chars. Patterns are
  settings.
* `git worktree add <dir>/<branch> -b <branch> <base>` (argument list). Changes tab:
  `git diff --stat` + `git diff <base>...HEAD` + uncommitted `git diff`, refreshed on file-edit events.
* Repo rules: read `COORDINATION.md`, `AGENTS.md`, `CLAUDE.md` at repo root into coordinator context.
* GitHub (off by default): `gh issue edit --add-label claimed --add-label "lane: claude" --add-assignee @me`,
  `gh issue comment --body "CLAIM lane:claude branch:<b> next:<line>"`; Release reverses and comments
  `RELEASE …`. PRs: `gh pr create` with `Part of #N`/`Closes #N`, lane label, "Built by Claude/Codex" first
  line. No merge command exists anywhere in the code; a test asserts `gh pr merge` and `cleared` never
  appear in any built command.
* Cleanup: `git worktree remove` only after PR merged (`gh pr view --json state`) or user confirms; never
  `git branch -D`.

## 10. Tauri surface

Commands (every one validates ids exist and paths canonicalize under the expected root):
`settings_get/set, accounts_list/add/update/remove, setup_check,
ask_send/stop/retry, group_start/round/auto/stop/summarize/post,
project_list/create/update/delete, files_list/upload/read, chat_send, decision_answer,
thread_create/send/stop/resume/switch/approve/deny/rerun, thread_diff,
artifact_list/get/version/create_from_text/save_version/export/open_external, issues_list, claim/release`.
Events to the UI: `session-event`, `status-changed`, `queue-changed`, `artifact-changed`, `account-status`.

## 11. Dependencies (proposed; each listed in README with its reason)

Rust: `tauri` 2, `tokio`, `serde`/`serde_json`, `rusqlite` (bundled), `uuid`, `anyhow`/`thiserror`,
`similar` (diffs), `rand` (tokens), `dirs`, `toml`, `tracing` (local file only), `nix` (process groups,
socket perms). No HTTP client crate at all.
Front end: `svelte`, `vite`, `typescript`, `markdown-it`, `dompurify`, `highlight.js`, `mermaid`
(bundled, used only inside the artifact iframe). No fonts or CDNs.
Tauri plugins: `dialog` (Download folder picker), `notification` (optional desktop notifications). No
updater plugin.

## 12. Tests

Unit: command plans for every role × profile × backend × account (default vs folder) including env set/
removed; parsers over `docs/samples/*`; hand-made fixtures for usage-limit/unauthorized; trimming; auto-round
clamp; status machine; branch naming; MCP token check, unknown ids, tool sets per role, cap/queue; artifact
versioning; protocol CSP headers; the "no forbidden flags" test.
Integration: fake backend binary (`tests/fake_cli.rs`) replaying recorded JSONL; coordinator spawns one fake
Claude worker + one fake Codex worker, message one, create artifact, assert statuses and coordinator notes.

## 13. Milestones (from the brief)

1. ✅ `cli-notes.md`, this plan.
2. App shell, Settings, Check setup.
3. Ask + group chat.
4. Artifacts + sandbox.
5. Projects, threads, workers by hand.
6. Coordinator + MCP.
7. GitHub.
8. AppImage, `.desktop`, README, full test run against real CLIs.

## 14. Decisions before milestone 2

* Claude account #1 (default folder) is signed out — sign in with `claude` in a terminal before Check setup.
* This PC is Ubuntu 24.04, not Bazzite. Build on the host here; keep the distrobox steps in the README for
  Bazzite. Confirm that's right.
* Front end: Svelte (recommended) vs plain TS.
