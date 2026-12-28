# CLI notes (verified 2026-12-17)

Verified against **Claude Code 2.1.351** (2.1.352 for the usage-limit sample) and **codex-cli 0.178.0** on this machine by running `--help` for
every command below and recording real sessions. Raw recordings are in [`samples/`](samples/) (home and
temp paths replaced with `/home/user`, `/work`, `/chat-empty`); the parser unit tests use them as fixtures.

Re-verify whenever either CLI updates: `claude --version`, `codex --version`, and the commands in
"How these were recorded" at the end.

---

## Findings that change the design

1. **Claude takes several user messages in one process.** `--input-format stream-json` works: each
   line on stdin is one user message, each turn ends with a `result` event, and the process waits for
   the next line. One long-running process per Claude worker/coordinator is the plan.
2. **Claude can pause for approval.** With `--permission-prompts host --permission-prompt-tool stdio`
   the CLI sends a `control_request` (`subtype: can_use_tool`) on stdout and waits for our
   `control_response` on stdin. So Claude threads get real Approve / Deny buttons.
   (`--permission-prompt-tool` is not listed in `--help`; it is what the help text means by "the SDK host".
   If it ever disappears, fall back to `--permission-prompts none` = auto-deny + "Re-run with approval".)
3. **Codex has a long-running protocol mode: `codex app-server` (JSON-RPC 2.0 over stdio).** It gives
   streaming text deltas, item events for commands and file edits, thread status flags
   (`waitingOnApproval`), real approval requests we can answer, and rate-limit updates. It is marked
   *experimental*, so the Codex backend keeps a fallback to `codex exec --json` + `codex exec resume`.
4. **`codex exec` cannot ask for approval.** It rejects any approval request (stderr warning says so).
   In exec mode: deny + show "Re-run with approval".
5. **`codex exec --json` does not stream text.** Only `item.completed` with the whole message. Another
   reason to prefer app-server; in exec fallback the panel shows "thinking…" then the full reply.
6. **The default Claude account must be started *without* `CLAUDE_CONFIG_DIR`.** Setting
   `CLAUDE_CONFIG_DIR=~/.claude` makes Claude look for `~/.claude/.claude.json` instead of `~/.claude.json`
   and report "configuration file not found". So an account's folder is optional: empty = default
   (unset the variable), anything else = set `CLAUDE_CONFIG_DIR`. Same rule for `CODEX_HOME`
   (empty = default `~/.codex`; a missing folder is a hard error, exit 1).
7. **Both CLIs load the user's own config, plugins and MCP servers by default.** Chat seats and workers
   must opt out (Claude: `--strict-mcp-config --setting-sources ""`; Codex: see the open question below),
   or the user's own MCP servers show up inside Council sessions.
8. **Council is built inside a distrobox on Bazzite.** `/etc/os-release` says Ubuntu 24.04 because the
   shell runs in the podman/distrobox container `claude` (`/run/.containerenv`); the kernel is Bazzite's
   (`*.fc45`). `claude`, `codex`, `git`, `gh` live in `~/.local/bin` / `/usr/bin` and are reachable both in
   the container and on the host (same `$HOME`). Tauri's build libraries were installed in the container
   with `apt` (see README).
9. **Usage limits show up as a structured event.** Recorded for real (`samples/claude-usage-limit.jsonl`):
   `rate_limit_event.rate_limit_info.status = "rejected"`, then a synthetic assistant message, then
   `result` with `is_error: true`, `api_error_status: 429`, `terminal_reason: "api_error"` and text
   "You've hit your weekly limit · resets … · out of usage credits". `claude auth status` still says
   signed in, so the limit is only visible once a prompt is sent.

10. **A Codex chat seat has tools unless they are switched off.** Even with `--ignore-user-config`, a plain
    `codex exec` session lists ChatGPT's built-in connectors (`mcp__codex_apps__*`: GitHub incl. merge,
    wallet, site deploys, Spotify…), `web__run`, image generation, shell, code mode and multi-agent tools.
    `-c mcp_servers={}` does **not** remove servers (overrides merge), and per-server
    `-c mcp_servers.<n>.enabled=false` fails for servers that come from plugins ("invalid transport").
    What works: `--ignore-user-config -c web_search="disabled"` plus `--disable <feature>` for `apps`,
    `plugins`, `remote_plugin`, `browser_use`, `browser_use_external`, `computer_use`, `image_generation`,
    `goals`, `multi_agent`, `pets`, `in_app_browser`, `shell_tool`, `unified_exec`, `view_image`,
    `tool_suggest`, `hooks`, `sleep_tool`, `skill_mcp_dependency_install`, `code_mode_host`. After that
    the model's attempt to call a tool failed with "code-mode host is disabled". **`--disable` with an
    unknown name is a hard error** ("Unknown feature flag"), so Council intersects this list with
    `codex features list` (cached per Codex binary). Read-only sandbox + an empty folder remain as backstops.
    The same problem applies to app-server sessions (workers, milestone 5): `app-server` has no
    `--ignore-user-config`; revisit there.

11. **Workers, verified for real (milestone 5).** Recordings: `claude-worker-approve.jsonl`,
    `codex-worker.jsonl`, `codex-worker-resume.jsonl`.
    * Claude: `--allowedTools` as one comma-separated argument works, rules with spaces included
      (`Bash(git status:*)`). Allow-listed commands and Edit/Write run without asking; anything else
      sends `can_use_tool`; `{"behavior":"allow","updatedInput":…}` runs it; `--disallowedTools` entries
      (e.g. `Bash(curl:*)`) are refused without asking and listed in `result.permission_denials`.
      **Chained commands** (`a && b`, redirects) only pass if every part is allowed, so the worker brief
      asks for one command at a time and file edits through the file tools.
    * Codex app-server: `workspace-write` lets the model write `/tmp` and `$TMPDIR` unless
      `sandbox_workspace_write.exclude_slash_tmp` / `exclude_tmpdir_env_var` are set (Council sets both).
      Network off → the command fails, then Codex asks to retry with network (an approval request).
      **`.git` stays read-only inside the sandbox even when listed in `writable_roots`**, so every
      `git add`/`git commit` asks for approval; Council offers "Allow for this thread", which answers
      `acceptForSession`.
    * `thread/resume {threadId, cwd, sandbox, approvalPolicy, config}` in a fresh app-server process
      continues the conversation. `turn/steer {threadId, expectedTurnId, input}` adds a message to a running
      turn; `turn/interrupt {threadId, turnId}` ends it (`turn/completed` with status `interrupted`).
    * The user's own MCP servers: `-c mcp_servers.<name>.enabled=false` works for servers from config
      (verified with `mcpServerStatus/list`: 0 tools), but `codex app-server` refuses to start for a
      plugin-provided one (`cua_repl`: "invalid transport in `mcp_servers.cua_repl`"). Council switches off
      every enabled server from `codex mcp list --json` and drops any the app-server refuses, retrying.
      Workers also get `--disable` for `apps`, `plugins`, `remote_plugin`, `browser_use`,
      `browser_use_external`, `computer_use`, `image_generation`, `pets`, `in_app_browser`, `tool_suggest`,
      `hooks`, `skill_mcp_dependency_install`, `multi_agent`, `goals` (shell and editing stay on).

12. **MCP servers belong to an account, not to the machine.** `claude mcp list` shows Blender, Gaea,
    Cascadeur, REA and Claude-in-Firefox for the default account but only claude.ai connectors for
    `~/.claude-new`. So Council keeps its own list (Settings → Shared tools, imported from
    `codex mcp list --json`) and passes it to every worker: Claude via `--mcp-config` (with
    `--strict-mcp-config` unless the project allows account connectors) plus allow rules `mcp__<name>`;
    Codex via `-c mcp_servers.<name>.…` for servers its own config lacks. Verified: a `~/.claude-new` worker
    connected to all five imported servers (335 tools).

13. **MCP from both CLIs, verified for real (milestone 6).** A Claude coordinator given
    `--mcp-config '{"mcpServers":{"council":{"type":"stdio","command":"<council>","args":["mcp"],"env":{…}}}}'`
    called `mcp__council__spawn_worker`; a Codex worker started with `-c mcp_servers.council.*` worked
    alongside. Codex's sandbox still asks before `git add` and again before `git commit` (two separate
    approvals even after "accept for session", since they are different commands).

### Current account state (no credentials were read; only the CLIs' own status commands)

| Account | Folder | Status command | Result |
|---|---|---|---|
| Claude #1 | default (`~/.claude`, `~/.claude.json`) | `claude auth status --json` | Signed in (re-signed 2026-12-17); **weekly limit reached** until Dec 18 |
| Claude #2 | `~/.claude-new` | `CLAUDE_CONFIG_DIR=~/.claude-new claude auth status --json` | Signed in (subscription) |
| ChatGPT | default `~/.codex` | `codex login status` | Signed in with ChatGPT |


---

## Claude Code (`claude`)

### Flags Council uses

| Need | Flag(s) | Notes |
|---|---|---|
| Non-interactive | `-p` / `--print` | Skips the workspace-trust dialog; only run in folders Council owns or the user chose. |
| Streaming output | `--output-format stream-json --verbose` | `--verbose` is required with stream-json in `-p` mode. |
| Token-level text | `--include-partial-messages` | Adds `stream_event` lines (Anthropic SSE shapes). |
| Several messages, one process | `--input-format stream-json` | One JSON line per user message on stdin. |
| Echo our own sends | `--replay-user-messages` | Lets the timeline confirm a message was accepted. |
| Session id | `--session-id <uuid>` (new) / `-r, --resume <id>` | We pick the UUID up front, so it is known before the first event. |
| Fork on resume | `--fork-session` | For "Switch model" without touching the old session. |
| Skip saving | `--no-session-persistence` | Not used for chat seats (they resume); available if needed. |
| Turn tools off | `--tools ""` | Init event shows `"tools": []`. Used for chat seats. |
| Choose tools | `--tools "Read,Grep,Glob,Edit,Write,Bash"` | Built-in set made available. |
| Allow / deny rules | `--allowedTools`, `--disallowedTools` | Pattern syntax `Bash(git status:*)`, `Edit`. |
| Permission mode | `--permission-mode default\|acceptEdits\|plan\|dontAsk\|manual\|auto` | Never `bypassPermissions`. |
| Who answers prompts | `--permission-prompts host\|none` | `none` = auto-deny. |
| Answer prompts over stdio | `--permission-prompt-tool stdio` | Enables `control_request` / `control_response`. |
| Extra folders | `--add-dir <dir...>` | Project `files/` folder. |
| MCP | `--mcp-config <json-or-file>` + `--strict-mcp-config` | Only Council's MCP server. |
| Ignore user settings | `--setting-sources ""` | No user hooks/plugins/permissions leak in. |
| System prompt | `--append-system-prompt <text>` | Coordinator template, project instructions. |
| Model | `--model <alias-or-id>` | Aliases: `fable`, `opus`, `sonnet`. Council passes a generic `opus` choice as the exact ID `claude-opus-5-6` (below). |
| Effort | `--effort low\|medium\|high\|xhigh\|max` | Optional per seat. |
| Sign-in check | `claude auth status --json` | `loggedIn`, `authMethod`, `loginExpiresAt`, `configDirectory`. Exit 0 either way: read `loggedIn`. |
| Version | `claude --version` | `2.1.351 (Claude Code)` |

**Never used:** `--dangerously-skip-permissions`, `--allow-dangerously-skip-permissions`,
`--permission-mode bypassPermissions`, `--bg`, `--remote-control`, `--plugin-url`,
`--chrome`, `-w/--worktree` (Council makes its own worktrees).

`--restricted` looks useful for chat seats and read-only workers (drops code-running tools, confines file
tools to working dirs, ignores user settings). Not needed for chat seats since `--tools ""` already
removes everything; worth testing for the *Read only* profile in milestone 5.

### Event stream (stdout, one JSON object per line)

| `type` / `subtype` | Meaning | Council uses it for |
|---|---|---|
| `system/init` | Start of each turn. `session_id`, `tools`, `mcp_servers` (name + status), `model`, `permissionMode`, `cwd`, `claude_code_version`. | Save session id; check MCP server connected; status `starting` → `working`. |
| `system/status` | `status: "requesting"` etc. | Spinner. |
| `stream_event` | Raw SSE: `message_start`, `content_block_start/delta/stop`, `message_delta`, `message_stop`. Text in `event.delta.text` when `delta.type == "text_delta"`. | Live text. |
| `assistant` | Whole assistant message. `message.content[]` has `text`, `tool_use` (`id`, `name`, `input`), `thinking`. | Timeline rows, tool calls. |
| `user` | Tool results (`tool_result`, `tool_use_id`, `content`, `is_error`) and replayed user messages. | Expandable tool rows. |
| `system/permission_denied` | A tool call was denied. | Denied row + "Re-run with approval". |
| `control_request` (`subtype: can_use_tool`) | Needs approval. `request_id`, `tool_name`, `input`, `description`, `permission_suggestions`. | Status **waiting for you**, Approve/Deny card. |
| `rate_limit_event` | `rate_limit_info.status` (`allowed` and `rejected` both recorded), `resetsAt`, `rateLimitType`, `unifiedWindows.*.utilization`. | Account strip; **usage limit** when not allowed. |
| `system/task_summary`, `system/post_turn_summary` | Short status (`status_category`, `status_detail`, `needs_action`). | Last-activity line in Workers pane. |
| `result` | End of turn. `subtype` (`success`/`error_*`), `is_error`, `result` (final text), `num_turns`, `duration_ms`, `permission_denials[]`, `terminal_reason`, `usage`, `session_id`. | Status → **idle**; denial list; errors → **failed**. |

`total_cost_usd` appears in `result` even on a subscription; Council ignores it (no API billing involved).

### Approval reply (verified)

CLI → us:
```json
{"type":"control_request","request_id":"8d34…","request":{"subtype":"can_use_tool","tool_name":"Bash",
 "input":{"command":"touch made.txt","description":"Create empty file made.txt"},"description":"…","permission_suggestions":[…]}}
```
us → CLI (deny shown; allow is `{"behavior":"allow","updatedInput":<input>}`):
```json
{"type":"control_response","response":{"subtype":"success","request_id":"8d34…",
 "response":{"behavior":"deny","message":"User denied in Council"}}}
```
The model then sees the denial and `result.permission_denials` lists it. **Allow path not yet exercised
live** — first task of milestone 5.

### User message on stdin
```json
{"type":"user","message":{"role":"user","content":"text here"}}
```
Closing stdin ends the process after the current turn.

### MCP config shape (standard; live test in milestone 6)
```json
{"mcpServers":{"council":{"type":"stdio","command":"/path/to/council","args":["mcp"],"env":{"COUNCIL_SOCKET":"…","COUNCIL_TOKEN":"…"}}}}
```
Passed inline as one `--mcp-config` argument (no temp file needed). Tools appear as
`mcp__council__<tool>`; allow them with `--allowedTools "mcp__council__*"`.

### Command shapes

Chat seat (cwd = empty app-owned temp folder):
```
claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages
  --tools "" --strict-mcp-config --setting-sources "" --session-id <uuid> [--model M]
```
Follow-up after restart: same, but `--resume <uuid>` instead of `--session-id`.

Worker, *Edit in worktree* (cwd = worktree):
```
claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages
  --replay-user-messages --session-id <uuid>
  --tools "Read,Grep,Glob,Edit,Write,Bash,TodoWrite"
  --allowedTools "Read Grep Glob Edit Write TodoWrite mcp__council__* Bash(cargo build:*) … Bash(git status:*) Bash(git diff:*) Bash(git add:*) Bash(git commit:*)"
  --disallowedTools "Bash(git push:*) Bash(curl:*) Bash(wget:*) WebFetch WebSearch"
  --permission-mode default --permission-prompts host --permission-prompt-tool stdio
  --strict-mcp-config --mcp-config '<json>' --setting-sources "" --add-dir <project files>
  --append-system-prompt '<project instructions + worker brief rules>'
```
*Read only*: `--tools "Read,Grep,Glob,Bash"`, allow only read-only Bash patterns, `--permission-mode plan` is
**not** used (it changes model behaviour); rely on rules + prompts instead.
*Edit and push*: add `Bash(git push origin <own-branch>:*)` and `Bash(gh pr:*)` to the allow list.

---

## Codex (`codex`)

### Flags Council uses (`codex exec`)

| Need | Flag(s) | Notes |
|---|---|---|
| Non-interactive | `codex exec [PROMPT]` | `-` or no prompt → read stdin. |
| JSON events | `--json` | JSONL on stdout; logs/warnings on stderr. |
| Sandbox | `-s read-only\|workspace-write` | Never `danger-full-access`. |
| Working root | `-C <dir>` | |
| Outside git | `--skip-git-repo-check` | Chat seats run in an empty non-repo folder. |
| Extra writable dir | `--add-dir <dir>` | Writable, not read-only: for project `files/` only in edit profiles. Read-only sandbox can already read anywhere. |
| Model | `-m <model>` | |
| Approval policy | `-c approval_policy="never"` | `exec` has no `-a` flag; top-level `codex` does. |
| Resume | `codex exec resume <SESSION_ID> [PROMPT]` | Has **no** `-s`/`-C`: pass `-c sandbox_mode="…"`, `-c approval_policy="…"`; cwd from process. |
| No persistence | `--ephemeral` | Not used (we resume). |
| Ignore user config | `--ignore-user-config` | Auth still from `CODEX_HOME`. Drops user MCP servers, but also user model defaults. |
| MCP via config | `-c 'mcp_servers.council.command="…"' -c 'mcp_servers.council.args=[…]' -c 'mcp_servers.council.env={K="v"}'` | Verified: `codex … mcp list` shows `council` enabled. |
| Sign-in check | `codex login status` | Prints `Logged in using ChatGPT`, exit 0. Missing `CODEX_HOME` → exit 1. |
| Version | `codex --version` | `codex-cli 0.178.0` |

**Never used:** `--dangerously-bypass-approvals-and-sandbox`, `--dangerously-bypass-hook-trust`,
`-s danger-full-access`, `--approve-for-me` (that hands approvals to an automatic reviewer instead of the
user), `--search`, `--remote` with `ws://`, `--trust` (persists trust into the user's config).

`-c` is marked "Deprecated" in help but still works; it is the only way to set MCP servers per run.
Wrap all `-c` building in one function so it is easy to switch to a profile file
(`-p <name>` layers `$CODEX_HOME/<name>.config.toml`) if `-c` is removed. Writing into the user's
`CODEX_HOME` is a last resort.

### `codex exec --json` events (verified)

```json
{"type":"thread.started","thread_id":"01a28554-…"}
{"type":"turn.started"}
{"type":"item.completed","item":{"id":"item_0","type":"agent_message","text":"pong","phase":"final_answer"}}
{"type":"turn.completed","usage":{"input_tokens":13252,"cached_input_tokens":9472,"output_tokens":5,…}}
```
Expected other item types (from the protocol; not yet recorded in exec mode): `command_execution`,
`file_change`, `mcp_tool_call`, `reasoning`, `todo_list`, `error`; plus `turn.failed`, `error` events.

### `codex app-server` (preferred for coordinators and workers)

```
codex app-server --listen stdio://
```
JSON-RPC 2.0, one message per line. **Only `stdio://`** — never `ws://` or `unix://` (no ports).
`codex app-server generate-json-schema --out <dir>` writes the full schema locally; vendor it into
`src/backends/codex/schema/` at build time for reference, and re-run when Codex updates.

Verified handshake and turn:
```
→ {"id":1,"method":"initialize","params":{"clientInfo":{"name":"council","version":"0.1.0"}}}
← {"id":1,"result":{…}}
→ {"method":"initialized","params":{}}
→ {"id":2,"method":"thread/start","params":{"cwd":"/work","sandbox":"read-only","approvalPolicy":"on-request"}}
← {"id":2,"result":{"thread":{"id":"01a28554-…"}}}
→ {"id":3,"method":"turn/start","params":{"threadId":"01a28554-…","input":[{"type":"text","text":"…"}]}}
← notifications: thread/status/changed, turn/started, item/started, item/agentMessage/delta …,
   item/started {type: commandExecution}, thread/status/changed {activeFlags:["waitingOnApproval"]}
← SERVER REQUEST {"id":0,"method":"item/commandExecution/requestApproval",
   "params":{"threadId","turnId","itemId","reason":"The workspace is read-only. Allow touch …?","command":"…","cwd":"…"}}
→ {"id":0,"result":{"decision":"decline"}}          (others: accept, acceptForSession, cancel)
← item/completed {commandExecution, declined}, account/rateLimits/updated, item/agentMessage/delta …,
   thread/status/changed {type:"idle"}, turn/completed
```
Other methods we need: `thread/resume` (after app restart), `turn/steer` (message mid-turn),
`turn/interrupt` (Stop), `thread/read`. Server requests to handle: `item/commandExecution/requestApproval`,
`item/fileChange/requestApproval`, `item/permissions/requestApproval`, `item/tool/requestUserInput`,
`mcpServer/elicitation/request`. Anything unknown → reply with an error, log it, mark the thread
**waiting for you** only if it is an approval.

Notifications we use: `item/agentMessage/delta`, `item/started`, `item/completed`,
`item/commandExecution/outputDelta`, `item/fileChange/patchUpdated`, `turn/plan/updated` (progress
checklist), `turn/diff/updated`, `thread/status/changed`, `turn/started`, `turn/completed`, `error`
(`codexErrorInfo`), `account/rateLimits/updated`, `thread/tokenUsage/updated`.

### Usage-limit and sign-in detection

| CLI | Signal | Status |
|---|---|---|
| Claude | `rate_limit_event.rate_limit_info.status == "rejected"` (verified), `result.api_error_status == 429` (verified), or limit wording in `result.result` | usage limit |
| Claude | `claude auth status --json` → `loggedIn:false`; or a `result` error about authentication | not signed in |
| Codex app-server | `error` / `turn/completed` with `codexErrorInfo: "usageLimitExceeded"` (also `rateLimitExceeded`, `sessionBudgetExceeded`) | usage limit |
| Codex app-server | `codexErrorInfo: "unauthorized"` | not signed in |
| Codex | `account/rateLimits/updated` → `primary.usedPercent` | account strip % |
| Codex exec | `turn.failed` / `error` event message text | fallback text match, kept in one function |

Claude's limited state is recorded (`claude-usage-limit.jsonl`). Codex's is not; its parser tests use
hand-made fixtures, marked as such.

### Noise to expect
The user's Codex config loads their own MCP servers (`node_repl`, `cua_repl`), which log
`ERROR codex_mcp::connection_manager` lines to stderr every turn. Harmless, but stderr must never be
shown as an error by itself; only JSON error events count.

---

### Allowed websites (verified 2026-12-17, claude 2.x, codex-cli 0.178.0)

- **Claude:** `--tools` must include `WebFetch`, and a bare `WebFetch` in `--disallowedTools` overrides
  every allow rule. `WebFetch(domain:iana.org)` matches only that host; `WebFetch(domain:*.iana.org)`
  matches `www.iana.org`. Council allows both for a plain entry. Other hosts reach the host prompt.
- **Codex:** only *permission profiles* limit the network by domain; the older `sandbox` /
  `sandbox_workspace_write` settings are all-or-nothing, and the two don't mix (send no `sandbox` in
  `thread/start`). A profile passed in `thread/start`'s `config` works in `app-server`:
  `default_permissions = "council"`, `features.network_proxy = true`,
  `permissions.council = {extends = ":workspace", filesystem = {":tmpdir" = "deny", ":slash_tmp" = "deny",
  "<repo>/.git" = "write", "<repo>/.git/worktrees/<wt>" = "write"}, network = {enabled = true, domains =
  {"**.example.com" = "allow"}}}`. `**.x` is x and its subdomains, `*.x` subdomains only.
  The worktree's own git folder must be named explicitly: `:workspace` keeps the workspace's `.git`
  read-only, and naming only the common `.git` isn't enough. A blocked domain fails inside the sandbox
  ("domain is not on the allowlist"), then Codex asks to re-run outside it (a normal approval request).
  `codex sandbox -P <profile> -C <dir> -- <cmd>` tests a profile without a model turn.
- **Codex, saved profile** (0.178.0 and 0.180.0, against a stand-in model server): Codex saves the profile's
  *name* with the chat. Another client that opens it without that profile in its config, such as the ChatGPT
  app, gets "Could not load saved permission profile `council`: default_permissions requires a
  `[permissions]` table". So Council leaves the chat on the built-in profile its own one extends:
  `thread/settings/update {threadId, permissions}` right after `turn/started` changes the saved name and later
  turns, not the running one, and each `turn/start` asks for `permissions: "council"` again. Both need
  `capabilities.experimentalApi` in `initialize`. While a goal is active Codex starts turns itself with the
  saved profile, so Council's stays until the goal ends. Putting `[permissions.council]` in the user's config
  instead breaks Codex when no `default_permissions` is set there.

### Cloud (verified 2026-12-18, codex-cli 0.178.0, Claude Code 2.x)

- **Codex:** `codex exec --cloud --json [--env <id>] <prompt>` streams the usual exec events from a cloud
  task (usage reports zero tokens). Without `--env` it uses OpenAI's default environment with the repo of the
  cwd's git remote checked out, never one saved for that repo. With `--env` it sends only the ID: the
  environment must include the repo.
  `exec resume` refuses `--env` and `-m`: "Cloud resume uses the thread's saved environment and model"
  (both from the 0.178.0 source). The stream
  can end with "app-server stream disconnected: Cloud stream ended. Reopen the conversation to
  reconnect" while the task keeps running. `codex exec resume --cloud --json <thread> <prompt>` sends a
  follow-up; while a turn is running it fails with "remote thread already has an active turn". There's
  no documented passive exec attachment. Tasks can commit and push branches.

  **Monitoring after stream loss** (0.178.0 help and fake CLI tests). The top-level help has no
  `codex cloud` command. Both `exec --help` and `exec resume --help` advertise `--cloud` and
  `--json`. Resume reads a missing prompt from stdin. Neither help nor the interactive resume
  help documents a passive JSON watch, status query, intermediate message or log export, or replay
  cursor. Council verifies flags via local help before dispatch. It never uses an empty prompt to
  probe the service. Duplicate item phases are suppressed within a stream. A new turn may reuse IDs.

  **What a lost turn records** (fake CLI tests only). `cloud_monitor.disconnect` holds the cause, `phase` (how far
  the turn got), `elapsed_ms` since the launcher started, `reason` (`busy`, `capacity`, `sign_in`, `stream_lost`,
  `unrecognized`, `none`; absent when the diagnostic couldn't be read to its end) and, when several turns were
  lost in a row, `earlier` and the `first` loss. A follow-up that exits with code 1 seconds later is its own
  loss and never proves why the first stream ended. None of it is CLI text. Output is read to its end after the
  launcher exits. If a child keeps it open, Council watches until 60 seconds pass without a new event of the
  turn. One unreadable line doesn't hide a bound `turn.completed` after it. A bound `turn.failed` is recorded
  once the output after it was checked, for at most 4 seconds if it stays open. Another task's receipt or word
  of a lost stream there leaves the outcome uncertain. A result that never arrived stays unknown.

  To compare an authorized test task, match the task ID and branch in Council to the task at
  chatgpt.com/codex. Compare the last event time and last progress category with the last matching
  item in the task view. Council records local receipt times. Later steps, logs and even completion
  can be visible only in Codex after a disconnect. A busy timestamp records one explicit rejection.
  A CLI help check gives no evidence about remote work. Restore monitor should add no Codex turn.
  For a completed task, **Draft summary request** prepares a follow-up. **Send** starts a new turn
  on that task. Check its answer and reported branch commit separately from the original result.

- **Claude Code:** `--cloud "<task>"` creates a cloud session only interactively (`--print` is refused);
  static inspection of the installed 2.1.353 binary found the separate strings
  `Created cloud session: ` and `Resume with: claude --teleport `. This does not establish the
  complete terminal transcript, line order or exit behavior. The offline fixtures model a
  nonempty title, a `View: https://claude.ai/code/session_…` line and a matching resume hint,
  including PTY line endings and optional ANSI styling. This transcript was not verified live.
  Council accepts at most one creation banner. Only the View link identifies the session.
  A resume hint, if present, must match. Council never executes it. `claude -p "<msg>" --cloud <session-id>` sends a message (json output is only
  `{ok, session_id, url}`; stream-json is refused), so replies can't be read from the CLI. Self-hosted
  environments (`--environment ccpool_…`) can be started with `-p` (not tested). A cloud session runs
  under the account that started it; one on an account at its usage limit did nothing.

### Read-only reviews

Council cannot verify read-only execution on either cloud provider. It refuses read-only
cloud creation, retries, follow-ups and reconnects, including for existing threads. This
does not stop work already running remotely. Inspect or stop it on the provider website.
For a local reviewer select **On this computer** or explicitly request `cloud=false` with
`permission_profile="read_only"`. Council never switches placement automatically.

### Claude cloud workers

Choose a signed-in Claude account and **In the cloud** in New thread. Enable the independent
`claude_cloud_default` in project settings to make this the default. GitHub features, an accessible
GitHub base and [Claude Code on the web](https://code.claude.com/docs/en/claude-code-on-the-web)
with repository access are required. The web environment controls the model and permissions.
Only send cloud-safe tasks, house rules, project instructions and follow-ups. Council launches in
a fresh clone of the verified GitHub base and supplies no Council tools, local attachments
or working tree changes. The path stays fixed for that Claude account, account configuration
folder and GitHub repository under `$XDG_DATA_HOME/council/claude-launchers/<key>/repo`
(default data root `~/.local/share`). Same-path launches take turns until the local CLI exits.
Their remote sessions can run concurrently. Each temporary clone is removed on normal exit.

**Manual folder setup.** If Claude requests trust, first inspect claude.ai/code and any
recovery link. A session may already exist. Wait until no launches for that account and
repository are pending. Open a terminal in the exact empty folder shown in the launch
error, using the selected account's configuration (`CLAUDE_CONFIG_DIR` for a custom
account). Run interactive `claude` yourself, review the prompt, and decide whether to
trust that repository's future checkouts at this path. Exit Claude before starting a
new task. Never place local work there. If the folder contains files after a crash or
manual setup, inspect and move them aside yourself. Council refuses nonempty folders,
unrecognized terminal output, prompts and inconsistent session links. It never grants
trust or automatically retries an uncertain launch.

For MCP, use `spawn_worker` with `backend="claude"`, `cloud=true` and `edit_in_worktree`.
Omit device and start_from_branch. Choose `cloud=false` for local tools, graphical work or review.
The launcher checks the selected account and CLI help (2.1.353 advertises
`--cloud [description|session_id|url]`). It never types into the terminal. Handle permissions,
onboarding and login yourself. On a timeout or missing receipt check claude.ai/code before
starting another worker. The remote task may already exist.

Council saves the session ID and the GitHub repo and base SHA (`cloud_env` for Claude).
`cloud_pending` means a session exists. Use the web link to read replies, check completion
and stop the session. Marking a thread done or removing it does not cancel remote work.
Messages require a matching CLI acknowledgement. Restart and **Check GitHub delivery** never
send another prompt. The project heartbeat reports new pushes to an existing coordinator.
`read_worker.cloud_delivery.verified_head` reports a pushed branch only
when GitHub confirms it descends from the launch commit. A checkpoint may still change.
After confirming completion, have a local reviewer inspect that exact commit and pass its
full SHA to `record_review` as `expected_sha`. Every backend requires this field for both
verdicts. Capture the 40-character lowercase SHA before review. A new push or an older verdict
without a recorded `expected_sha` requires another review.

#### Ownership, recovery and draft PRs

Council reserves each branch in SQLite before starting a local, device or cloud worker.
The same SQLite write records the branch, base, repository and checkout path. Editing the project
does not release the original reservation or move it into the new repository. Either a shared GitHub repository
or a shared checkout path blocks a second claim on the same branch. Distinct repositories
with distinct checkout paths can use the same branch name. Local-only reservations keep their original
checkout path even when a project later adds a GitHub repository. Reservations last until the thread is removed. Codex launcher
clones are separate for each repository and base. When upgrading older databases, Council uses
the saved Claude repository pin where present and otherwise the repository recorded on the project.
It cannot reconstruct previous project settings. GitHub ancestry proves the commit descends from the base.
It cannot prove who pushed it. Other installations and people with write access can still
change the branch. Stop the remote session before removing its thread or reusing its branch.

Council checks the saved reservation again before dispatching queued messages, retries
and detached check-ins, and before each GitHub write in an issue claim or release.
If the destination changes, restore the original project settings before continuing.
A command already sent may still finish. Check the original issue for partial changes
such as a removed label without a release comment.

While Claude launches, Council refuses to mark the thread done or delete it or its project.
Council saves each validated Claude link for manual recovery as it arrives. A usable session
requires exactly one receipt, a fully drained terminal and a successful launcher exit within
60 seconds. A launcher that stays open after printing a link will time out. For timeouts,
nonzero exits and duplicate or conflicting receipts, inspect the timeline and claude.ai/code
manually. Stopping the local launcher cannot cancel a remote task.

Council pins the first Codex cloud thread ID. Every subsequent thread.started event must match,
including the first event after reconnect. A conflict preserves the original ID, records the
discrepancy and disables automatic follow-ups and reconnects. Inspect chatgpt.com/codex manually.

For either backend, only the initial launch can consume the saved configuration to create a
session. Recovery requires the original metadata and an existing session ID. If interrupted
before confirmation, inspect claude.ai/code or chatgpt.com/codex before starting another worker.
Council cannot tell whether the provider created a session before the interruption.

Council binds publication to the original checkout, GitHub repository, branch, base and
the exact review and visual sign-off entries. Replacing either decision, even at the same
SHA, requires a fresh confirmation. A visual request records the worker commit in
`signoff_sha` alongside the image IDs. A changed or unknown commit, a newer request,
or a missing pin expires the old request. Request fresh approval for that revision.
Once sign-off is requested, even a legacy worker without the visual flag must
resolve pending or rejected visuals with a fresh approval before publication.
When GitHub confirmation is enabled, only an exact `Allow` on the original
operation's card authorizes it. Conditional text declines the operation.

A local scratch worker without a Git repository can request owner approval of
concept images only. The card binds those image IDs to the worker and its
scratch folder. Initializing Git before answering expires the card. Git-backed
work requires a resolved commit even for concepts. Visual publication requires a
commit-bound approval that includes a final visual from that worker.

Publication failures, including a changed HEAD during confirmation, mark only the
captured review stale and update its open timeline immediately.

For local workers, Council checks that the clean worktree belongs to the reserved checkout
and that origin has exactly one fetch and one push destination for the configured repository.
It pushes the reviewed SHA to that branch over HTTPS from an isolated Git repository. Device
worktrees cannot use this isolated push path. Before pushing, Council lists open PRs for the
head branch across all bases in the destination repository. Creation requires zero matches.
An update requires exactly one open draft with the recorded URL, repository, branch and base.
Ready PRs, ambiguous results and lookup errors block the push. Council repeats the destination
check after publication for local and cloud drafts. After checking the remote SHA and
local destination again, Council updates the original checkout's `refs/remotes/origin/<branch>`
only if its pre-push value still matches. A concurrent fetch wins. If tracking cannot be
updated, inspect the remote and fetch origin before retrying. GitHub cannot lock PR state during a Git
push. A PR opened or marked ready after preflight may receive the push before Council detects
the change. Inspect GitHub before retrying a failed verification.

GitHub accepts a mutable branch for PR creation and offers no expected-head condition there.
For local and cloud workers Council checks the reviewed SHA after label setup, creates only
a draft and verifies the returned PR URL, repository, branch, base, open draft state and head SHA.
Council checks the remote SHA again and records the URL and success note in the same SQLite
transaction that checks the latest decisions. GitHub actions and SQLite writes cannot be
atomic together. If verification fails, a push or draft may already exist on GitHub.
Inspect it before retrying. Repositories without draft support cannot use this flow.
Council never promotes the draft. Check the latest SHA and review again after any push before
marking it ready. Use repository rules to dismiss stale approvals and require current checks.
Council cannot prevent another actor from promoting or changing a PR after verification.

## Open questions for later milestones

1. **Codex without the user's MCP servers and connectors.** Solved for `exec` chat seats (finding 10).
   For app-server sessions (workers, coordinator): solved with `--disable` features plus per-server
   `enabled=false` overrides (finding 11).
2. ~~Claude allow path~~ — verified in milestone 5 (finding 11).
3. **Claude MCP live test** with the real `council mcp` helper — milestone 6.
4. ~~Codex app-server `thread/resume` after a restart~~ — verified in milestone 5 (finding 11).
5. **Workspace-write sandbox on Bazzite** (Codex uses Landlock/bubblewrap); confirm it works inside the
   immutable host, since Council runs Codex on the host, not inside distrobox.

## How these were recorded

All runs used a throwaway folder and Claude account #2 (`CLAUDE_CONFIG_DIR=~/.claude-new`), model `sonnet`:

| Sample | Command |
|---|---|
| `claude-chat.jsonl` | `echo "Reply with exactly: pong" \| claude -p --output-format stream-json --verbose --include-partial-messages --tools "" --strict-mcp-config --setting-sources "" --no-session-persistence --model sonnet` |
| `claude-worker-streamin.jsonl` | two stdin messages 40 s apart; `--input-format stream-json --replay-user-messages --tools "Read,Bash" --allowedTools Read --permission-prompts none` |
| `claude-permission-host.jsonl` | `--permission-prompts host --permission-prompt-tool stdio`, answered `deny` |
| `codex-chat.jsonl` | `echo … \| codex exec --json -s read-only --skip-git-repo-check -C <empty> -` |
| `codex-resume.jsonl` | `echo … \| codex exec resume --json --skip-git-repo-check -c sandbox_mode="read-only" -c approval_policy="never" <id> -` |
| `claude-usage-limit.jsonl` | default account at its weekly limit, chat-seat flags, `env -u CLAUDE_CONFIG_DIR` |
| `codex-appserver.jsonl` | `codex app-server --listen stdio://`, read-only sandbox, `on-request`, approval answered `decline` (lines starting `>> ` are what we sent) |
