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

## 6. Ask and group chat (as built in milestone 3)

* **One CLI process per reply.** A reply is `claude -p` / `codex exec` with the prompt on stdin, streamed
  back, then the process exits. Stop = SIGTERM to the process group. No idle processes are left around.
* **Ask**: each seat has its own session. Claude: first turn `--session-id <uuid we choose>`, later turns
  `--resume <uuid>`; Codex: first turn creates a thread, later `exec resume <thread_id>`. Each seat runs in
  its own empty, stable folder `~/.local/share/council/seats/<seat-id>` (Claude finds sessions by folder).
  The session id is saved only after a successful turn, so a failed first turn (e.g. usage limit) never
  leaves an id that can't be resumed. Retry re-sends the exchange's prompt in the same session.
* **Group chat**: "Start group chat" turns the Ask chat into a group chat: the prompts and answers stay as
  the shared timeline, and each participant gets a new *group* seat. Every group turn is a fresh,
  unsaved session (`--no-session-persistence` / `--ephemeral`) whose prompt is the brief's preamble plus
  the labelled transcript, so the transcript is the only context and trimming is real.
* Trimming: drop the oldest whole messages (always keeping the first) until ≤ 60 000 characters; a single
  huge message is shortened from its start. The UI says how many were left out.
* Engine: `Round` = each participant once, in seat order, each seeing earlier replies of the round. `Auto
  rounds N` is clamped to 1..=5. Stop cancels the current turn and the rest. Any failed turn (usage limit,
  signed out, error, timeout) stops the engine and shows why. One engine per chat. Posting while idle
  starts one round; posting while running joins the next turns. Summarize = one fresh turn by the chosen
  model, labelled as a summary.
* Usage limits found in real turns update the account strip (`account-limit` event) and the Ask seat
  toggles (limited accounts start unticked).
* Group chats inside projects (project instructions + files) come with projects in milestone 5.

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
| `list_workers(finished?, search?, before?, limit?)` | coordinator | id, title, status, last activity, branch, issue. Finished workers only on request, except those whose pull request is open |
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

## 8. Artifacts and the sandbox (as built in milestone 4)

* Store: `artifacts` + `artifact_versions` in SQLite; files `~/.local/share/council/artifacts/<id>/v<n>.<ext>`
  (project artifacts will live under `projects/<id>/artifacts/`). Versions are immutable; every save is
  `v<n+1>`. Stored paths are re-checked to be inside the artifact's own folder before reading. 5 MB cap.
* Created by "Open as artifact" on a reply (any fenced block, kind from the fence language, or the whole
  reply as a document), by the user (Artifacts → New, paste or pick a file), and by "Ask to change…" (the
  note + current version go back to the seat that made it; the first code block of its reply becomes the
  next version). Models will create them directly through MCP in milestone 6.
* Preview (right pane, or popped out into its own window):
  - **HTML**: `<iframe sandbox="allow-scripts">` loading `council-artifact://localhost/<token>/index.html`.
    Each token is random and maps to exactly one (artifact, version); the path must be exactly
    `/<32-hex>/index.html` or `/image.svg`, so nothing else on disk is reachable. Responses carry
    `default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; …;
    sandbox allow-scripts`, `nosniff`, `no-store`, `no-referrer`.
  - **Mermaid**: the same sandboxed iframe; the page inlines the bundled `mermaid.min.js` (no network)
    with `securityLevel: 'strict'`, and the diagram source goes in as escaped text.
  - **SVG**: `<img>` from the same protocol (scripts in SVG never run as an image).
  - **Markdown**: markdown-it with raw HTML off + DOMPurify. **Code**: highlight.js (escaped output,
    sanitized to `<span class>` only) with line numbers. **CSV**: parsed in the front end, sortable table.
* Toolbar: version picker, Changes (unified diff between any two versions, from Rust/`similar`), Edit (saves
  a new version), Ask to change…, Copy, Download (system Save dialog; refuses Council's own folders), Open
  (temp copy opened with `xdg-open`; HTML gets the same CSP as a `<meta>` tag), pop-out window, link back
  to the chat it came from.
* App CSP adds only `frame-src council-artifact:` and `img-src council-artifact:`. Capabilities: main
  window and `popout-*` windows; the only plugin permission is `dialog:allow-save`.
* **Sandbox self-test** (`scripts/sandbox-selftest.sh`): starts the real app with throwaway data folders
  and `COUNCIL_SELFTEST=sandbox`. A probe page in the real preview iframe tries `fetch`, XHR, WebSocket,
  image beacons, `ipc://` and `http://ipc.localhost`, `window.__TAURI_INTERNALS__.invoke`, the WebKit IPC
  message handler, `window.top.document`, the parent's Tauri object, storage, cookies, popups, form
  submission and top-level navigation; Rust separately counts calls to a `selftest_probe` command. A
  Mermaid diagram must also render. A **control run** (`sandbox-control`: no CSP, `allow-same-origin`)
  must be caught by the same probe, which proves the probe can see a leak. Both pass on WebKitGTK 2.52.

## 8b. Projects, threads and workers (as built in milestone 5)

* **Project**: name, short code (for branch names), instructions, optional repo (stored as its top
  level; base branch defaults to the current one and must exist), optional GitHub `owner/repo`, default
  worker accounts, coordinator account (milestone 6). Files in `projects/<id>/files/` (flat, names checked,
  25 MB each; drag-and-drop upload; preview for text, Markdown and images; PDFs open externally).
* **Thread = one worker.** "New thread" picks title, task, account, permission profile, optional model.
  With a repo: `git worktree add projects/<id>/worktrees/<branch> -b <branch> <base>`; branch from the
  pattern (`claude/<short>-t<n>-<slug>`; `<short>-<issue>` once issues arrive). An existing branch is never
  reused. Without a repo: a scratch folder.
* **One long-running process per worker** (`projects/worker.rs`): Claude stream-json in/out with approvals
  over stdio; Codex app-server with `thread/start|resume`, `turn/start`, `turn/steer`, `turn/interrupt`.
  Messages from the user go straight in (mid-turn too). Every stdout line is stored raw; events become
  timeline items (`thread_items`: user, assistant, tool with input/output, approval, denied, error, system)
  and the status (`projects/status.rs`, unit-tested): starting → working ⇄ waiting for you → idle; failed,
  stopped, usage limit; done when the user marks it.
* **Approvals**: Approve, Allow for this thread (Codex `acceptForSession`; Claude adds that exact command to
  the thread's rules), Deny. Actions Claude refuses outright under the profile show as "Blocked" with
  **Re-run with approval** (adds exactly that rule for this thread, restarts with resume, asks it to retry).
* **Stop / Resume / Interrupt / Switch / Mark done / Remove**: Stop kills the process group; Resume restarts
  with the saved session id (`--resume` / `thread/resume`); after an app restart, running workers come back
  as "stopped" and resume the same way. Switch account or model starts a fresh session with a handoff
  summary built from the timeline and `git` (no model call); the branch stays. Remove deletes the
  worktree only on request, refuses a dirty one unless forced, and never deletes the branch.
* **Changes tab**: `git diff <merge-base>` (commits + uncommitted) by file, plus untracked files; refreshed as
  the worker runs tools.
* **Worker brief** (system prompt): project instructions, its folder and branch, commit as you go, don't
  push (unless Edit and push; never merge), follow the repo's COORDINATION/AGENTS/CLAUDE.md, keep a
  checklist, one command at a time, ask one question when a decision is needed, end with a summary.
* **Worker tools** (changed after review): workers get the user's MCP servers from Settings → Shared tools
  on every account and CLI; per project: servers on/off, Codex browser (on), Codex computer use (off),
  account connectors (off). Chat seats stay tool-free.
* Done in milestone 6: the worker cap and queue, coordinator notes, desktop notifications. Still open:
  group chat inside a project (milestone 8 polish).

## 8c. Coordinator, MCP and the project chat (as built in milestone 6)

* **Project chat** = the coordinator's timeline (plus the reviewer's, merged, a message sent to both shown
  once). The coordinator is a thread of kind `coordinator` (reviewer: `reviewer`), read-only, in the repo
  (or the files folder), long-running like a worker, on the account picked in the chat header. Its system
  prompt is the project's editable template (default in `projects/coordinator.rs`; placeholders
  `{project}`, `{instructions}`, `{cap}`, `{repo_rules}` — the repo's COORDINATION/AGENTS/CLAUDE.md).
* **Second seat**: optional account (usually the other backend). Gets a message when `@reviewer` (or
  `@<account name>`) is mentioned, one of its messages is replied to or "both reply" is on, prefixed with what the coordinator said since the
  reviewer last spoke. Tools: list/read workers, artifacts, files, ask_user — no spawn/message/stop.
* **MCP**: `council mcp` (same binary) relays stdio JSON-RPC to the app over
  `$XDG_RUNTIME_DIR/council/mcp.sock` (0600), one connection per request, never a port. Each session gets
  a random 256-bit token (env `COUNCIL_TOKEN`) bound to its thread, revoked when the session ends; the token
  decides the tool set and the project. Claude gets it via `--mcp-config` (+ `mcp__council__*` allowed,
  `MCP_TOOL_TIMEOUT=900000`), Codex via `-c mcp_servers.council.*` (+ `tool_timeout_sec=900`).
* **Tools**: coordinator — spawn_worker, list_workers, read_worker, message_worker, stop_worker, ask_user,
  create/update/list/read_artifact, list/read_file. Worker — ask_user, artifacts, files. Ids are thread ids
  or numbers; anything outside the caller's project is refused.
* **ask_user**: a decision card (2–4 options, one recommended, or a free answer) in the project chat and the
  asking thread; the asking thread shows "waiting for you"; the call waits up to 9 minutes, then tells the
  model the answer will arrive as a message (which Council sends when the user answers).
* **Notes**: a supervisor task watches every status change. Workers that finish, fail, hit a usage limit,
  wait for the user or are stopped produce `[Council] Thread N "title" …` notes, delivered when the
  coordinator is idle (held while it works; prepended to the user's next message if it isn't running).
  The user writing to a worker produces a note too. Desktop notifications via `notify-send` (Settings).
* **Cap**: Settings → Workers at once (default 3). Extra workers are created (worktree included) as
  `queued` and start in order as slots free, also after a restart.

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
  line. No merge command exists anywhere in the code; tests assert that `gh pr merge` never appears in a
  built command and that only `github/clearance.rs` can add `cleared`.
* **As built in milestone 7**: `src-tauri/src/github/` runs the user's `gh` (Settings → gh path, off unless
  GitHub features are on). Every command passes `check_args`, which refuses `gh pr merge`, GraphQL merge
  mutations and adding a `cleared` label, except the one command of `github/clearance.rs`: in a repository
  that has that label, publication adds it for the reviewed commit, checks the head and review again, and
  takes it off if either moved. Claim on worker start (issue set + GitHub on): create missing
  labels, `--add-label claimed --add-label "lane: <backend>" --add-assignee @me`, comment
  `CLAIM lane:<backend> branch:<b> next:<title>`. Release: remove both labels, comment `RELEASE <where>`.
  "Push and open PR": `git push -u origin <branch>` with `gh auth git-credential` as a one-off helper,
  then `gh pr create` with "Built by Claude|Codex (via Council)", `Part of|Closes #N`, the worker's last
  summary and the lane label. From issue: open, unclaimed issues go to the coordinator with the issue text.
  Coordinator tools `github_issue_list/view/update/create`, `board_list`, `board_set_status`; every write
  asks the user first (Allow/Deny card; Settings switch).
* **Board (requested 2026-12-17, built in milestone 7):** a native recreation of the GitHub Projects
  board (not an embedded page). Read through `gh api graphql` (Projects v2: items, status/fields, views)
  plus issues and PRs; cached in SQLite so it opens instantly and works offline; refreshed on demand and
  on an interval while open. Board and table views grouped by Status; issue detail with comments, labels,
  assignees, linked PRs and the Council thread working on it. Edits (move card, set fields, assign, label,
  comment, create issue) go through `gh` with an argument list and show what will change before sending.
  The coordinator gets matching tools (`github_issue_list/update`, `github_project_set_status`). Needs the
  `project` scope on the user's `gh` login (`gh auth refresh -s project`, run by the user).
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
2. ✅ App shell, Settings, Check setup.
3. ✅ Ask + group chat.
4. ✅ Artifacts + sandbox.
5. ✅ Projects, threads, workers by hand.
6. ✅ Coordinator + MCP.
7. ✅ GitHub and the board.
8. AppImage, `.desktop`, README, full test run against real CLIs.

## 13b. After milestone 7

- **Updates:** a signed executable per GitHub release, installed in the distrobox at
  `~/.local/share/council/app/council`; the app checks at launch and every 6 hours and installs by
  itself (restarting at launch unless a worker is running). Not an AppImage: its bundled Ubuntu text
  libraries hang in Bazzite's fontconfig 2.18 (blank window).
- **Allowed websites** (Settings): workers fetch these without asking; see cli-notes "Allowed websites".
- **Coordinator approvals** (project switch): the coordinator may answer a worker's request only when
  `projects::routine` says the command is routine — shell commands with no push, delete, discard,
  network, privileges, process control, substitution or writes outside the worktree. It answers through
  `approve_worker_request`; the worker's timeline notes who decided. Everything else stays with the user,
  who can always answer first.
- **Repo settings for Claude** (project switch): `--setting-sources project`, so the coordinator and
  Claude workers load the repo's CLAUDE.md, `.claude/skills` and `.claude/settings.json`. Without it
  (`""`) none of these load (verified). Never the user's `~/.claude`; never for chat seats.
- **Review before PRs:** a read-only worker (or the second seat) calls `record_review` on another
  worker; it's stored on that worker with the reviewed commit. `open_pr` (coordinator: any worker;
  worker: only its own) pushes and opens the PR through Council only when the latest review passed on
  the current commit and the worktree is clean, after the usual GitHub Allow/Deny unless that's off.
  The user's repo may auto-merge PRs when CI passes, by the `cleared` label Council adds to a reviewed
  commit; Council itself never merges.
- **Project group chats:** "Group chat" in the project chat opens a group chat between the coordinator's
  and the second seat's models, seeded with the last 20 project-chat messages. Each turn gets the
  project's instructions and shared text files in its prompt, and seats run in the project's repo with
  read-only access (Claude: Read/Grep/Glob only; Codex: read-only sandbox, approvals never, no network; its shell runs
  through the `shell_tool`, `unified_exec` and `code_mode_host` features, which stay on for these seats). "Send summary
  to coordinator" posts the latest summary into the project chat. Listed under the project, not in Ask.
- **Visuals:** `share_media` (any session) copies a PNG/JPEG/WebP/GIF from under the home folder into
  `<data>/projects/<id>/visuals/` (checked by its first bytes, max 25 MB); the window loads it from
  `council-visual://localhost/<id>` (CSP `img-src` allows that scheme only for images). Images show in the
  sharer's timeline (the project chat for the coordinator and second seat), the project's Visuals gallery,
  and a desktop notification. What the coordinator shares for a worker shows in both places, and it can show
  a worker's earlier media in project chat by its visual ID. `ask_user` takes visual IDs for its card.
  A before and after are two files in one call (`before`), stored as a pair (`visuals.before_id`) that opens
  in the comparison view. Workers are told never to join them into one image.
- **Graphical workers** (`visual`, set at start): brief says concept art first (Tripo when the project uses
  it) → `request_visual_signoff` → build with progress images → final images, review and sign-off.
  A sign-off is a decision card with images (Approve / Request changes + what to change); the answer
  marks the images and records a `signoff` item with the commit. `open_pr` for graphical workers also
  needs an approved sign-off of the current commit. Only the user signs off.
- **Media** (`share_media`, Visuals → Add media): videos (WebM; MP4/MOV with `gstreamer1.0-libav`) and
  3D models (GLB, binary FBX) besides images, sniffed by their first bytes. Models open in a bundled
  three.js viewer (orbit, frame, clay/wireframe, animation clips, meshopt-compressed GLB). WebKitGTK
  won't play `<video>` from a custom scheme, and breaks off blobs above about 2 MB with a decode error. So
  videos up to 1 MB play from a blob, and larger ones (≤500 MB) from a server on 127.0.0.1 behind a random
  key (`video_player.rs`). WebKitGTK lets no page copy frames from the latter, so the studio has no still
  pictures of them. The scheme sends `Access-Control-Allow-Origin: tauri://localhost` for those fetches and supports byte ranges.
  CSP: `media-src blob: http://127.0.0.1:*`, `connect-src … council-visual:`, `script-src 'self'
  'wasm-unsafe-eval'` (meshopt's WebAssembly decoder; no JS eval). Verified in the real window.
- **Guided setup:** the coordinator has `council_setup` (read), `change_settings` and `change_project`.
  Every change is an Allow/Deny card with the exact before → after (always, regardless of the GitHub
  confirmation setting) and is validated like the Settings page. Sign-ins, shared tools, installs,
  computer use and account connectors stay with the user. "Set up with the coordinator" in the project
  chat starts the walkthrough.
- **Cloud workers** (Codex cloud tasks; `projects/cloud.rs`, `worker::spawn_cloud`): started with
  `codex exec --cloud --json [--env]` from a shallow "launcher" clone of the project's GitHub repo on its
  base branch (never from an unpushed local branch). No local worktree; the brief tells them to push
  branch `codex/<ticket>-<slug>` and not open a PR. The stream often ends while the cloud workspace boots
  ("Cloud stream ended"). The task may continue. Council preserves the last observations and warns
  once after 45 minutes without progress. Restart restores local monitoring without submitting work.
  Only explicit messages use `exec resume --cloud <id> <prompt>`. Council retries an explicit busy
  rejection up to three times at two-minute intervals, keeping the same message first in line.
  After exhaustion, the rejected message and all later messages remain visible in the timeline.
  Restore the monitor and retry the oldest rejected message or send the oldest pending message.
  Resolve uncertain delivery by checking Codex and acknowledging without resending. Each held
  message needs its own action. Restart never sends a prompt or reconstructs a queue from history.
  When a turn ends, Council notes the branch's commit on GitHub. Reviews,
  sign-offs and `open_pr` use that remote commit (`current_head`); the PR is created for the pushed
  branch. Cloud workers don't count toward the local worker limit, can't use Council's tools or local
  apps, and graphical work can't run in the cloud. Verified for Codex (`real_cloud`) in about six minutes.
- **Claude Code on the web** uses the same cloud choice and a separate opt-in project default.
  See [CLI notes](cli-notes.md#claude-cloud-workers) for launch, recovery and delivery checks.
- **P0 coordination** (from the user's gap analysis):
  - House rules (Settings → Workers): for every worker, plus reviewer and graphical-work rules, placed
    before the project's instructions in local and cloud briefs. "Instructions" on a worker shows
    exactly what it's told (`thread_instructions`).
  - Delivery state from local refs only (`git::delivery`): uncommitted changes, commits not on
    `origin/<branch>` (or never pushed). Shown on each worker, in `list_workers`. The list reads up to six
    worktrees at a time (three on each other computer) and waits 20 seconds at most; a worker that wasn't read in time says `unknown`.
  - Heartbeat (`projects/heartbeat.rs`, every `heartbeat_minutes`, default 5; 0 = off): Council checks
    without a model and notes the coordinator once per state about stalled workers (no progress for
    `stall_minutes`, cloud workers excluded) and stopped workers with work not on GitHub. Follow-ups
    (`schedule_followup`/`cancel_followup`, table `followups`, migration 12) are checked every 30 s
    and survive restarts. A coordinator that isn't running is woken with waiting notes only if the
    user has used it before (it has a session), the heartbeat is on, and it isn't at a usage limit.
  - `resume_after_restart` (off by default): workers that were running when Council closed are
    resumed at start-up and their coordinator is told.
  - Worker cap raised to 64.
- **Coordinator rules:** Settings → Coordinator rules (every project) and Project → Coordinator rules
  (that project), appended to the coordinator's prompt after Council's defaults; workers never get them.
  The coordinator can propose changing a project's rules through change_project (user approves).
- **Council Remote** (opt-in, off by default; the user approved it as the one exception to "no network of
  its own" besides the update check, and it only listens, never calls out). `remote/`: axum on
  127.0.0.1:`remote_port`; `tailscale serve --bg <port>` (run once by the user) gives tailnet-only HTTPS.
  Pairing: a one-time 256-bit code in a QR/link fragment (10 min, single use, 20 wrong tries cancel it)
  → a random device key in an HttpOnly, Secure, SameSite=Strict cookie; only SHA-256(key) is stored
  (`remote_devices`, migration 10). Every change needs the `x-council` header; the Host header must be
  the tailnet name or localhost (DNS rebinding); the window's CSP. The page is the same Svelte app:
  `api.svelte.ts` switches to `POST /api/invoke/<cmd>` and one `EventSource` (`/api/events`), fed by
  `remote::publish` from the window's event sink. `remote/dispatch.rs` is generated from commands.rs by
  `scripts/gen-remote-dispatch.py` (a test fails when stale); desktop-only commands (accounts, Remote,
  updates, local apps, self-test) are left out. Visuals at `/api/visual/<id>` (ranges), artifacts at
  `/artifact/<token>` with their sandbox CSP, uploads at `/api/upload/visual`. Phone layout below 760px
  (drawer sidebar, full-screen side pane), PWA manifest and a service worker that caches nothing;
  Council's notifications are forwarded as `notify` events and shown while the page is open.
  Cloudflare route (for devices that can't run a VPN): `remote_public_host` joins the Host allowlist;
  any request for it, or carrying Cloudflare's `cf-ray`/`cf-connecting-ip`, must carry a
  `Cf-Access-Jwt-Assertion` (so a tunnel without an Access application is refused). The token's
  signature isn't checked, since that would mean fetching Cloudflare's keys; the device key is the
  second lock. Pairing links can be made for either route.
  Verified in the real app: pairing, phone layout, media ranges, uploads, live events, refusal of
  desktop-only commands, device removal → 401 and the pairing screen.

### Knowledge (v0.1.21)

Per-project knowledge base (`knowledge`, `knowledge_files`, FTS5 `knowledge_fts`; migration 13). Kinds: decision, design, work, review, signoff, note, summary, doc. Repo docs are indexed incrementally by mtime (`knowledge.rs`), split by headings (levels 1–3), and are read-only in Council. Automatic records come from answered decisions, finished workers and recorded reviews (deduped). The view (`views/Knowledge.svelte`) has instant search across entries, chats and worker items; kind chips; cards; a docs outline with section-by-section reading; and Ask (one ephemeral seat on the coordinator's account, sources cited).

### Backup to GitHub (v0.1.21)

`backup/mod.rs`: the database in parts (`backup/archive.rs`: every table but `thread_items` as a SQLite file cut in parts, `thread_items` as JSON lines in blocks of 2000 row numbers, and of `events` only the lines Council reads back) + redacted settings + project files/visuals/artifacts, mirrored into a local clone (data/backup/repo, partial clone) and pushed as one commit per backup. The repo must be private (checked through `gh api` every time). Restore = one download of every file the clone lacks (`check_out`; `git restore` alone fetches them one by one) + checkout into data/restore-pending + restart; `apply_pending` swaps it in before the database opens and keeps the old data. Each swap has its own `before-restore-…` or `before-sync-…` folder; `.keep` and `.moved` in restore-pending let the next start finish one that was cut off, and a failed one is undone. A sync pull still waiting at start-up, with its swap not begun, is dropped (`drop_left_pull`), and `sync_on_start` looks again. `tidy_kept` thins the `before-sync` folders. `tidy_clone` clears what stopped downloads left in the clone, and starts a clone over 1,000 packs or 20 GB afresh. A backup counts only when `origin/main` is its commit and git's index holds every file it meant to store. Configuration and restore are desktop-only.

### Clone from GitHub (v0.1.21)

Project settings: with a GitHub repo set and no usable folder, "Clone from GitHub" clones it (default `~/Council/<repo>`, into an empty or new folder only).

### Voice to text (v0.1.22)

`voice.rs`: whisper-rs 0.16 (whisper.cpp, `vulkan` feature) with ggml-large-v3 in data/models, fetched once on request with curl and SHA-256-checked. The window records via getUserMedia (ScriptProcessor, resampled to 16 kHz with OfflineAudioContext) and sends raw f32 samples (`voice_transcribe`, or `/api/upload/voice` from Council Remote). WebKitGTK's microphone permission is granted only for audio-only requests within 10 s of `voice_arm` (a mic button press). The AppImage bundles GStreamer (`bundleMediaFramework`) so capture works on any host. Measured: RX 9070 XT, first clip 3.9 s including model load, about 1 s after.

### One model in a group chat (v0.1.22)

`group_run(…, only)`: one seat replies. The composer has a "who answers" picker and understands a leading `@name`.

### Parking lot (v0.1.23)

Migration 14 (`parked`, `park_scans`). `parking.rs` scans a conversation's new messages (cursor per source, at most every 90 s, one scan at a time) after a worker or the coordinator goes idle and after a project group-chat round; one ephemeral seat on the coordinator's account returns JSON ideas, deduplicated by normalized title. MCP: `park_idea` (everyone), `list_parked` and `update_parked` (not workers). View: `views/ParkingLot.svelte`; "Park" on project-chat, worker and group-chat messages.

### Settings sections, chat navigation (v0.1.23)

Settings is split into sections with a sticky save bar. Chats open at the bottom; `lib/JumpNav.svelte` jumps between your own messages.

### Sync and devices (v0.1.26–27)

Sync: `backup/mod.rs` tracks changes (`Store::change_count`), syncs 40 s after things go quiet (or every 5 min while busy) and on exit, and pulls newer data at start-up before the database opens (`sync_on_start`) when this computer has no unsynced changes; otherwise it records a conflict the user settles (`sync_resolve`). Per-computer settings (paths, Remote, devices, name) never travel.

Approval policy: `auto_approve` and `github_confirm_writes` are decided on each computer. `redacted_settings` writes the defaults in their place, and `keep_local` (called by `apply_pending`, which every restore, start-up pull and "use the other computer's" goes through) keeps the values here (including "all") and ignores what older backups hold. Defaults apply only where no choice has been saved, as on a new computer; a settings file that can't be read is left as it is. Updates and restarts don't rewrite settings (`startup_settings`). A new setting that widens what runs without asking belongs in both functions.

Devices: `devices.rs` + `node.rs`. A worker's folder on a device is `@device:path`; `git::git` runs git there through `council node` over SSH (BatchMode, ControlMaster), so Changes, delivery, reviews and PRs work unchanged. Workers start through `ssh … council node` with the CLI request as the first stdin line (read byte by byte, then `exec`); Council's MCP socket is forwarded with `ssh -R` to `/tmp/council-fwd-<thread>.sock`. `council node` starts only claude/codex/git/gh and reads files only under its home. Tested end to end with a stand-in ssh (tests/devices.rs).

## 14. Notes

* Builds happen in the `claude` distrobox (Ubuntu 24.04) on the Bazzite host; the app runs on either.
* Front end: Svelte 5 (runes) + TypeScript, no UI framework.
