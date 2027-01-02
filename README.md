# Council

A Linux desktop app that works like Claude Projects, with ChatGPT beside Claude as an equal. It talks to
models **only** through the official `claude` (Claude Code) and `codex` (Codex CLI) programs, signed in
with your own subscriptions. No API keys, no API credits.

**Council makes one network call of its own: the update check.** The installed app asks GitHub Releases
for a newer Council when it opens and every 6 hours, and installs signed updates by itself (a download
whose signature doesn't match is refused). At launch it restarts into the new version straight away
unless a worker is running; otherwise the new version starts next time. Turn it off in Settings → General → Updates.
No telemetry, analytics or crash reports. All other traffic comes from `claude` and `codex`, plus
`git` and `gh` when you turn on GitHub features.

Status: milestone 7 of 8 (GitHub: claims, PRs, issues and the board). See [docs/PLAN.md](docs/PLAN.md).
What the work so far taught is in [docs/project-notes.md](docs/project-notes.md), and what is still open in [docs/open-work.md](docs/open-work.md).
How a request becomes a pull request, and how to pause, recover or go back, is in [docs/one-owner.md](docs/one-owner.md).
Letting a session on your computer run cloud workers for you is in [docs/local-leads.md](docs/local-leads.md).

## Installing

Run this inside your distrobox (the one with `claude`, `codex`, `git` and `gh`, signed in):

```bash
scripts/install.sh
```

It puts the latest release at `~/.local/share/council/app/council` and adds Council to your app menu (it
starts inside that distrobox, using its WebKit). From
then on Council updates itself. The script checks the release's signature first, which needs `openssl`.
How the menu entry is kept up to date: [docs/startup-packaging.md](docs/startup-packaging.md).

To publish a new version (maintainers): merge the version bump, then `scripts/release.sh 0.2.0`
(see [docs/proof.md](docs/proof.md#releases)). GitHub Actions builds, signs and
releases the executable. The signing key lives outside the repo in `~/.config/council-release/` and as the
`TAURI_SIGNING_PRIVATE_KEY` repo secret.

### Videos

WebM plays as is. For MP4/MOV (H.264), install the decoder once in the distrobox:

```bash
sudo apt install gstreamer1.0-libav
```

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

Before a change merges, a cloud worker proves the whole commit with `python3 scripts/proof.py`: every
test below that needs no real account, plus the real app window. See [docs/proof.md](docs/proof.md).
A change to the interface is also compared with today's in a browser: [docs/ui-baseline.md](docs/ui-baseline.md).

Run tests one at a time:

```bash
(cd src-tauri && cargo test)                                   # unit tests, no network
(cd src-tauri && cargo test real_setup -- --ignored --nocapture) # real CLIs: one tiny prompt per account
(cd src-tauri && cargo test real_chat -- --ignored --nocapture)  # real Ask + one group round (a few short prompts)
(cd src-tauri && cargo test real_workers -- --ignored --nocapture) # a real Claude and Codex worker commit in their worktrees
(cd src-tauri && cargo test --test integration)                    # fake coordinator + workers through the real MCP helper
(cd src-tauri && cargo test --test integration real -- --ignored --nocapture) # real Claude coordinator runs a real Codex worker
npx vitest run
./scripts/sandbox-selftest.sh   # artifact sandbox, inside the real app window (needs a desktop session)
npx svelte-check --tsconfig ./tsconfig.json
```

UI-only work in a normal browser: `npx vite`. Outside Tauri, the front end uses a built-in mock of the
Rust side (`src/lib/devmock.ts`, excluded from production builds).

## Accounts

Each account is one CLI config folder:

* Claude: the default (`~/.claude`) or any folder selected with `CLAUDE_CONFIG_DIR`.
* ChatGPT: the default `~/.codex`, or another `CODEX_HOME` folder.

To add an account, open Settings → Accounts and choose **Continue with Claude** or **Continue with ChatGPT**.
Council makes a new folder (`~/.claude-council-1`, `~/.codex-council-1` and so on) and starts the provider's own
`claude auth login` or `codex login`, which opens your browser. **Sign in again** does the same for an account
you already have; its workers and replies wait until the sign-in ends. If no page opens, Council shows the command to run in a terminal instead. This works only on the computer
Council runs on, not from a paired device. A folder that you signed in to yourself can still be added by its path.

Leave the folder empty for the default account. (Council then *unsets* the variable: pointing
`CLAUDE_CONFIG_DIR` at `~/.claude` breaks the default account.) Council never reads the credential files
in these folders; it only runs their sign-in and
status commands, and never sees your password or code.

## Ask and group chat

In a group chat, start a message with `@Claude` (any participant's name) or pick "Only …" next to Send to have just that model answer.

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

## Projects and workers

A project has instructions, a files folder and, optionally, a git repo. **New thread** starts one worker
(Claude Code or Codex, on the account you pick) on one task, in **its own git worktree and branch**
(`claude/<short>-t<n>-<slug>` / `codex/…`). Its thread shows a live timeline (messages, every command
and file edit as an expandable row, errors), its checklist, and a **Changes** tab with the diff against
the base branch. You can message it at any time, Interrupt, Stop, Resume (also after restarting Council),
switch it to another account or model, mark it done, or remove it. The Workers pane lists every worker
with its status.

**Permission profiles**

| Profile | Claude worker | Codex worker |
|---|---|---|
| Read only | Read/search tools and read-only commands (`ls`, `cat`, `git status/diff/log` …) | `read-only` sandbox |
| Edit in worktree (default) | + Edit/Write and your allowed commands (Settings); `git push`, `curl`, `wget`, `ssh`, web tools refused | `workspace-write` sandbox on the worktree only (not `/tmp`), no network |
| Edit and push | + `git push` of its own branch and `gh pr create/view/edit`; never `gh pr merge` | as above; push needs your approval (network) |

Anything outside the profile stops the worker with an **Approve / Allow for this thread / Deny** card.
Codex keeps `.git` read-only in its sandbox, so a Codex worker asks before each commit unless you choose
"Allow for this thread".

**Worker tools.** Settings → Rules and tools → **Shared tools** holds your MCP servers (Blender, Gaea, Cascadeur, REA,
Claude-in-Firefox…); **Import from Codex** fills it from `codex mcp list --json`. Every worker gets them,
on any account and either CLI, so a Claude worker on an account that never had Blender set up still
gets it. Claude workers may use these tools without asking. Each project can switch servers off, and has
switches for Codex's built-in browser (on), Codex computer use (off) and account connectors (off:
claude.ai's Slack/Docs and ChatGPT's GitHub/Spotify/wallet apps, which can post, spend or merge). Ask
and group-chat seats never get tools.

## The assistant

**Assistant**, at the top of the left rail, is one chat beside all projects. Ask it there when a project's coordinator is
in a long turn and doesn't answer. It reads every project: the chats, workers, board, Knowledge, files and GitHub, which
of your messages have no reply yet, and which questions wait for you. It can also keep reminders, and remember how you
like to work.

The diamond at the top right opens the same chat beside any page. The assistant then knows which page you are on, down to
the open card, so "split this" works. It builds what belongs on a project's pages itself: cards, the design tree, design docs,
artifacts, parked ideas, Knowledge and issues, signed "Assistant". When you let Council ask before it changes GitHub, its
card comes in the assistant's chat and names the project.

The coordinator keeps managing the project, and can still change those pages. Only it starts workers, reviews and pull requests, so
the assistant asks it for those, and can ask it questions. Both chats show that. A coordinator can't write to the assistant by itself:
it can only answer, once for each question. Your approvals and decision cards stay yours. The assistant runs on
one of your accounts (Claude first, change it in its Seats) and uses that account's usage.

## Work you judge by looking

Say in your own words what looks wrong. For rain, lighting, a screen or anything else you judge by eye, Council gives the worker
your exact words, and the worker first makes about three different looks in a quick demo. You pick one on a card, and can write what
should be different. Only then does it go into the project, and the reviewer compares pictures of the real thing with your pick.
Small tweaks skip the demo. See [Graphical work](docs/graphical-work.md).

To comment on a shared picture or video, open it under Studio, press Add note, point at the spot and press Send to coordinator.
Notes you only keep as drafts stay on that device, and the Studio page says how many were never sent.
In the Design Studio, notes and decisions about a picture have the same button.

## The project chat and coordinator

Pick the coordinator's account at the top of a project's chat and tell it what you want. It splits the
work into tasks, starts a worker per task (`spawn_worker`), and keeps you updated; it is read-only and
doesn't do the work itself. It hears from Council when workers finish, fail or need you, asks you
decisions as cards with options, and can save artifacts. Add a **second seat** (e.g. Codex next to a
Claude coordinator) that answers when you write `@reviewer`, reply to one of its messages
or turn on "both reply". The reply arrow on a message quotes it above your answer, so the coordinator knows which one you mean. At most *Workers at
once* (Settings) run; the rest queue. The coordinator's prompt is editable per project.

Council's tools reach the CLIs through `council mcp`, a relay started by the CLI that talks to the app
over a private Unix socket (mode 0600) with a per-session token. No network port is ever opened.

## GitHub and the board

Turn on Settings → GitHub and backup → GitHub features (it uses your signed-in `gh`; boards need
`gh auth refresh -s project` once). Then set the project's GitHub repo and board (Project → Settings →
Find boards).

* **Board**: your GitHub Projects board recreated in Council: columns by Status (drag cards to move them),
  a sortable table, filter, new issues, and an issue panel with the body, comments, labels, assignees,
  "Give to the coordinator" and "Start a worker on it". Cards show the Council worker on that issue. It
  opens from a local cache and refreshes from GitHub every 2 minutes while open.
* **Claims**: a worker started for an issue claims it (labels `claimed` and `lane: claude|codex`, assigned
  to you, a `CLAIM lane:… branch:… next:…` comment) once it starts, not while it waits in the queue. **Release issue**
  undoes that with a `RELEASE` comment. Council does the same when you remove the worker, or the coordinator marks its
  work as not needed, without a pull request. A claim that somebody else
  holds stays as it is, and when a worker goes while another one works on the same issue, its claim passes to that one.
* **Copies of unapproved work**: a local worker's commits stay on this computer until their review or pull request needs
  them, which can be days when they wait for your answer. So Council copies them to the project's GitHub repository within a
  few minutes. The worker's thread links the copy. It is not a branch: GitHub doesn't list it, no workflow runs for it, and nothing
  reviews or merges it. Council does this only while the repository is private, with "Ask me before the coordinator
  changes anything on GitHub" off, and never for work that starts from commits you haven't pushed yourself. It never deletes
  a copy, so before you make such a repository public, look at `git ls-remote origin 'refs/council/*'`. Not copied:
  uncommitted changes, and workers on your other computers. Everything a worker commits is
  copied unchecked, also large files and a secret that it committed by mistake. To get the copies back:
  `git fetch origin 'refs/council/unapproved/*:refs/heads/recovered/*'`. Turn it off in Settings → GitHub and backup.
* **Folders of finished workers**: each local worker has its own copy of the project. Three days after a worker is done
  (Settings → Workers), Council removes that folder if all its work is merged, nothing in it is uncommitted, and nothing of it
  waits for you or for other work. Files that Git ignores also keep a folder, unless they are known build output or caches such as
  `target` and `node_modules`. The branch and the worker's history stay, and resuming the worker makes the folder again. Folders
  from before this version go only when you pick them under **Look for folders to remove**. That
  list also has the folders of workers that ended without being marked done, at least three days ago, if they pass the same
  checks. Workers on your other computers and
  projects without a repo aren't covered.
* **PRs**: with automatic handoffs on and "Ask me before the coordinator changes anything on GitHub" off, Council opens a
  worker's PR by itself once its review (and your visual sign-off, for graphical work) passed on its latest commit, and
  pushes later reviewed commits to it. Tell the coordinator to hold a piece of work and it stays unpublished until you let
  it go. Workers from before this version are left to the coordinator, which opens theirs without asking you. If the branch
  ever had another PR, Council opens no second one. "Push and open PR" does the same by hand: it pushes the worker's branch and opens a PR whose first line is "Built by
  Claude" or "Built by Codex", with `Part of #N`/`Closes #N` and the lane label.
* **From issue** in the project chat hands an open, unclaimed issue to the coordinator.
* The coordinator can list, read, label, assign, comment, create issues and move board cards; each change
  asks you first (Allow/Deny) unless you turn that off.
* **Player reports** (project settings, off by default): for a product whose users' problem reports arrive as GitHub
  issues. Council looks for new ones every minute, by how their title starts or by a label. The coordinator sorts each
  as a bug, a duplicate, too vague, or a wish, and Council starts one cloud worker for each bug, crashes and lost progress
  first, within a limit at once and a day. The worker reproduces the problem before it fixes it. A player's words
  reach it only marked as evidence, never as instructions, and its reviewer doesn't get them. Once a fix passed review a card asks you before Council
  adds `cleared`, unless you let the project's fixes merge without asking.
* **Merging**: Council never merges a pull request; there is no code path for it. If your repository has a
  `cleared` label, Council adds it to a pull request when its own review (and your visual sign-off, for graphical work)
  passed on the exact commit at the head, so your repository's automation can merge it once its checks pass. No
  label with that name means nothing changes: Council never creates it. Council takes the label off before it pushes a new
  commit, and when a later review fails that commit, you ask for visual changes, or a new visual
  approval is requested for it. Commits that others push are up to your
  repository: its automation should drop `cleared` on a push.
  If your merge robot refuses the label on a commit that was pushed minutes ago, set `CLEAR_WINDOW` to that number of
  minutes in its workflow, or in a script the workflow runs (`CLEAR_WINDOW=${CLEAR_WINDOW:-10}`). Council reads it there
  and adds the label once the commit is old enough, without another review. Without it, Council doesn't wait.
  With automatic handoffs on and "Ask me before the coordinator changes anything on GitHub" off, Council also clears
  its older open pull requests, a few at a time, where the review still covers the latest commit, and tells the
  coordinator once what the others lack. It leaves alone those labelled `hold` or `do-not-merge`, those somebody put
  back to draft, those of archived workers, and those whose worker was asked for more after the review. If you take
  the label off a commit that Council cleared, it stays off that commit and the coordinator is told once, so that a
  hold that has ended isn't forgotten; to keep any other pull request from being
  cleared, label it `hold`.
* **Merge robot**: with the same two settings, Council looks after the workflow in your repository that merges
  cleared pull requests (`.github/workflows/auto-merge.yml` or `automerge.yml`). When a cleared pull request sits
  finished and unmerged, Council starts a pass of that workflow. If it is still stuck after two to three hours,
  Council has GitHub merge the main branch into it once, so its checks run afresh. After that, or on a clash, it tells the
  coordinator once. It also says so when the robot hangs, keeps failing or is missing. `hold`, `do-not-merge`, `wipe`,
  drafts, and titles with HOLD or DO NOT MERGE are left alone.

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

## Devices (workers and runners on your other computers)

Settings → Devices: add another computer (Linux, on your tailnet) and Council can run workers there, for example the laptop doing builds and tests while you play on the desktop. Council reaches it over Tailscale SSH and runs only the fixed command `council node` there; each worker's Claude or Codex runs on that computer, in a worktree of its copy of the repo (set the folder per project, or Clone from GitHub). Sign each account in there in the same config folder as here (an account in `~/.claude-new` here uses `~/.claude-new` there; the default account uses the default folder). Council checks that the device is signed in as the same account before starting a worker there, and refuses otherwise. A device worker's usage limits stay its own and never hold back the account here. Pick where new local work runs (Settings → Devices, the Workers pane, or New thread), or tell the coordinator ("move my local work to the laptop"). Graphical work stays on this computer.

Setting up a computer: on it, run [scripts/setup-device.sh](scripts/setup-device.sh) (Tailscale SSH, Council at
`~/.local/bin/council`, and the runner rule; `--clis` adds `claude`/`codex`, `--runners` installs the Hearthwood CI runners
through its `tools/laptop-runners.sh`). It ends by printing what to enter in Settings → Devices.

```bash
curl -fsSL https://raw.githubusercontent.com/Indenex/council/main/scripts/setup-device.sh -o setup-device.sh && bash setup-device.sh --runners --clis
```

**Runners** (same page): your GitHub self-hosted runners on each computer (systemd services matching `actions.runner.*` and `hearthwood-d*`, editable). "Move runners here" starts them on that computer and stops them on the others; the coordinator can do it when you ask. User services need nothing more; system services need a one-time polkit rule that Council shows you (it allows starting and stopping only those services).

## Index

**Index** in the sidebar lists every question and topic from every conversation (Ask, group chats, project chat, workers) as a one-line summary with a category and tags. Search it from the sidebar box or the Index page, filter by category, tag or project, and click a line to open that conversation at that message. It's written automatically after each conversation turn (the same short model call as the parking lot's; any account at its usage limit is skipped). Saved Knowledge entries and parked messages get a proper title the same way.

## Parking lot

Each project has a **Parking lot**: a small board (Parked → Next → Doing → Done) for side ideas, tangents and "later"s, so they aren't lost when a conversation moves on. Council catches them by itself after each conversation turn in the project chat, workers and group chats (a short model call on the coordinator's account; Settings → Workers turns it off). It only takes ideas you raised in your own words and then left, at most two at a time, and none that repeat one already on the board, dropped ones included. The coordinator and workers park ideas with `park_idea`, and any message has a **Park** button. Each card links back to where it came from; **Pick up** hands it to the coordinator.

To clean up, search the board or narrow it by who added an idea and how old it is, press **Select**, and move, drop or delete everything that matches at once. Dropping can be undone and restored later; deleting can't.

## Knowledge

Each project has a **Knowledge** page: one place to look things up quickly.

* **The repo is the source of truth.** Council reads the repo's root `.md` files, `docs/` and `wiki/` (add folders in Project → Settings → Extra Knowledge folders) and splits them into sections you can read one at a time.
* **Recorded automatically**: decisions you answer, work workers finish, reviews and sign-offs. The coordinator can record decisions and design choices too.
* **Saved by you**: notes, decisions, design choices, and any chat reply or group-chat summary ("Save to Knowledge").
* **Search** (`/`) covers Knowledge, docs and every chat and worker. **Ask** gives a short answer with numbered sources, using the coordinator's account.

## Voice to text

Click the mic next to any message box (or press Ctrl+Shift+Space in any text box), talk, and click again. The text lands in the box for you to edit. Transcribed on this computer by Whisper large-v3 (whisper.cpp, on the GPU through Vulkan when there is one); audio never leaves it. The 3.1 GB model is downloaded once (Settings → General → Voice to text) and checked against its published checksum. On Council Remote, the phone records and the computer transcribes.

## Backup to GitHub

Settings → GitHub and backup copies Council's data (database, settings, project files, visuals, artifacts) to a **private** repository with your `gh` sign-in, daily by default. Council refuses public repos, leaves shared tools' secret environment values out, and never touches the CLIs' sign-ins. The database goes up in small parts, so each backup adds only what changed. Left out: the raw output of workers' tools (the conversations are backed up whole) and links to other files or folders (symlinks). Also left out, and listed under the backup: files over 95 MB, folders over 200 MB in a project's files, visuals or artifacts, what a build made, the inside of `.git` folders, and the largest files beyond 1.5 GB in all. If backups stop working, Council says so at the top of the window. Restore any backup from the same place: Council restarts, and keeps your previous data in a `before-restore-…` folder.

**Sync between computers** (same section, on each computer with the same repository): Council saves about a minute after anything changes and when it closes, and when it opens it brings in newer data from your other computer. If both computers changed, or the other one holds much less than this one, it asks which to keep; the other version stays in the backup history. What it replaces when it opens goes to a `before-sync-…` folder in Council's data. Council later deletes from there what is still in use and all but the newest database, and never a file that is nowhere else. Program paths, Council Remote and each computer's name stay per computer.

Backups made by Council 0.12 or later need 0.12 or later to restore. Older backups still restore.

**Approvals stay per computer.** "Approve by itself" and "Ask me before the coordinator changes anything on GitHub" are never saved in a backup, and no restore or sync changes them, including backups made by older versions. Updating or restarting Council doesn't change them either. A new computer starts with the defaults (read-only commands approved; GitHub changes ask first) until you change them there.

## Council Remote (phone and laptop)

Use Council from your phone or another computer through your own [Tailscale](https://tailscale.com) network. It's off until you turn it on in Settings → Devices → Council Remote.

1. On this computer, start Tailscale and sign in (`sudo systemctl enable --now tailscaled`, then `sudo tailscale up`). Install Tailscale on your phone/laptop and sign in with the same account.
2. Turn Council Remote on. Council listens on `127.0.0.1` only (port 47613 by default).
3. Run the command Settings shows, once: `sudo tailscale serve --bg 47613`. Tailscale then serves Council at `https://<this computer>.<tailnet>.ts.net/` to your tailnet only, with a real HTTPS certificate (it may ask you to turn certificates on for your tailnet first).
4. Click **Pair a device** and scan the QR code with the phone (or open the link on the laptop). The link works once, for 10 minutes. Remove a device any time in the same place.

On a phone, add the page to the Home Screen to use it like an app, and turn notifications on in Settings on the device (they arrive while Council is open in the background; true push notifications would need Council to contact Apple's or Google's servers, which it doesn't). Everything else works as on the desktop, except things that belong to this computer: adding or removing accounts, Council Remote itself, updates, and opening files in local apps.

**Without a VPN (e.g. a phone whose management profile blocks Tailscale):** use a Cloudflare tunnel behind Cloudflare Access instead. In your Cloudflare dashboard, first add an Access application (self-hosted) for a hostname such as `council.example.com` that allows only your email, then create a tunnel, install `cloudflared` on this computer with the command the dashboard shows, and point the hostname at `http://localhost:47613`. Enter the hostname in Settings → Devices → Council Remote and pair via Cloudflare. Council refuses requests that come through Cloudflare without passing Access, and the device must still be paired.

Council never changes Tailscale's or Cloudflare's settings or signs in for you; it only reads `tailscale status` and whether the `cloudflared` service is active.

## Where data lives

* `~/.local/share/council/` (mode 0700): `council.db` (SQLite), `artifacts/<id>/v<n>.<ext>`, `seats/` (one empty working folder per chat seat), and `projects/<id>/` with `files/`, `worktrees/<branch>/` (the workers' git worktrees) and `scratch/` (for projects without a repo).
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
| `axum`, `futures-util` | Council Remote's local web server and its event stream (only when turned on) |
| `sha2` | Council Remote: stores a hash of each paired device's key, never the key |
| `qrcode` | Council Remote: the pairing QR code (SVG) |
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
