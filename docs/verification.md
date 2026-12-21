# Shared verification

Council runs builds, tests and lints for its sessions through the `verify` tool
(`src-tauri/src/verify/`), so parallel workers stop queueing duplicate builds on
one machine.

## What a session gets

| Tool | Purpose |
|---|---|
| `verify` | Run one command (`cargo test --lib`, `npm run check`, …) on the caller's worktree as it is now, or on a pinned `commit` in Council's own clean checkout. Waits up to `wait_seconds` (default 420). |
| `verification_result` | Keep waiting for a run by id. |
| `verification_log` | Page through a run's full log. |
| `verification_status` | Lanes now, the project's recent runs, and totals (runs, reused, joined, queue waits, time saved). |

Workers verify their worktree or a commit. Reviewers, read-only sessions and the
coordinator verify pinned commits only, never a session's folder.

## Rules

- **Key.** sha256 over the key version, platform, project, git tree id, folder,
  argument list and toolchain version output (`rustc -vV`, `node --version`, …).
  Projects never share runs or results. For a pinned commit the toolchain is
  probed with only the commit's `rust-toolchain(.toml)` files laid out, and
  every run probes again where it actually ran; a mismatch makes it non-reusable. The tree
  id of a worktree includes uncommitted and untracked, non-ignored files (taken
  through a throwaway index). A clean worktree and its commit share a key, so a
  reviewer reuses the implementer's passing run of the same commit.
- **Reuse.** Only passing runs whose tree didn't change while they ran. Failures,
  timeouts, errors and interrupted runs always run again. `fresh: true` forces a
  new run.
- **No duplicates.** A request for a key already queued or running joins it.
- **Lanes.** Heavy (cargo build/check/test/clippy/doc/nextest, go, npm build
  scripts): one at a time (`COUNCIL_VERIFY_HEAVY`). Light (cargo fmt --check,
  npm test/other scripts, pytest): three at a time (`COUNCIL_VERIFY_LIGHT`).
  When a slot frees, a waiting run on the same tree goes first, then one from
  the same project, then the oldest.
- **Priority.** Runs start at lower CPU priority, nice +15 for heavy and +10
  for light (`COUNCIL_VERIFY_NICE` sets the heavy value; 0 turns it off), in
  the lowest best-effort I/O class, so the desktop and Council's window stay
  responsive. Local workers likewise start at nice +10 (`COUNCIL_WORKER_NICE`)
  with `CARGO_BUILD_JOBS` at half the cores unless set (`COUNCIL_BUILD_JOBS`),
  and worker starts are spaced `COUNCIL_SPAWN_GAP_MS` apart (default 1500).
- **Build folder.** Cargo runs of a project share
  `<data>/verification/target/<project>`, so dependencies compile once for every
  worktree and commit.
- **Commit checkout.** `<data>/verification/checkouts/<project>`, a detached git
  worktree of the project repository, reset and cleaned (except `node_modules`)
  per run; `node_modules` is linked from the project folder when missing.
- **Logs and records.** `<data>/verification/logs/<project>/<id>.log` and
  `<data>/verification/runs.sqlite` (separate from Council's database). Runs left
  queued or running by an earlier start are marked interrupted on first use.
- **Permission.** Plain argument lists only (no shell). The command must be in
  the vocabulary above and in Settings → allowed commands, unless auto-approve is
  Everything (`auto_approve = "all"`). Options that leave the checkout
  (`--manifest-path`, `--target-dir`, `--config`, absolute or `..` paths) and
  `cargo fmt` / `--fix` without a check are refused.
- **Limits.** Heavy runs stop after 45 minutes, light after 15. Folders on
  another computer and cloud workers aren't supported; they verify themselves.
