# Council-managed Codex patches

Council handles one explicit file-change request at a time. The owner or an authorized coordinator can approve the live evidence once. The provider receives a decline before publication so it cannot apply a duplicate change. A broken pipe prevents publication. Codex may describe the request as denied even when Council published the file. Inspect the result before retrying.

## Provider confirmation

Council retires the live review before writing the refusal. It watches the same ordered stdout stream while the write is pending. An intervening frame vetoes publication, even if a matching completion follows later. A partially written JSON response must finish once or the connection must close. The write timeout is five seconds.

After delivery the next event must be a terminal `item/completed` notification within three seconds. It must identify the same thread, turn and file-change item, have status `declined`, and reproduce the exact original changes. A bare `serverRequest/resolved`, a different patch, a missing field, any unrelated event, timeout or EOF prevents application. The observed event still goes through normal processing after retirement. The provider's terminal item closes the proposal. Policy, request and filesystem checks run again before publication.

This depends on an ordered provider stream and definitive terminal item semantics. A provider that sends a resolution first or omits the terminal changes cannot use managed publication. Fake-server tests cover an oversized refusal blocked in a real pipe and a withdrawal or replacement before completion. Real provider ordering has not been validated.

## Supported targets

Only a local, writable Codex worker in its assigned Council Git worktree is eligible. The MCP tool accepts the current request ID. Council takes the path, operation and contents from the verified pending event. A verified card can still be denial-only. Look for `fileChange.managed` on the live card.

| Contents | Lowercase extensions | Locations |
| --- | --- | --- |
| Documents | md, txt, rst | Worktree root or under docs, src, tests, fixtures |
| Source | rs, ts, tsx, js, jsx, svelte, py, css, go, c, h, cpp | Worktree root except build.rs, or under src, tests, fixtures, src-tauri/src, src-tauri/tests |
| Fixture data | json, jsonl, csv, xml | Under fixtures, tests/fixtures, src-tauri/tests/fixtures |

Every component is checked case-insensitively against protected instruction names including `COORDINATION.md`, `AGENTS.md`, `AGENTS.override.md`, `CLAUDE.md` and `CLAUDE.local.md`. These requests cannot become verified evidence for either creation or editing.

All parent directories must exist. Every nested target also requires Linux Landlock ABI 2 or later and successful restriction of the publication thread. Unsupported kernels, filesystems or syscalls fail closed. No directories are created. The adapter rejects hidden components, Git and agent metadata, several sensitive name patterns, moves, removals, multiple targets, symlink traversal and multiply linked inputs. Extension checks do not establish content safety. Inspect the entire diff, particularly source code that could run during a later build.

Creates use the complete proposed text and mode 0600. Edits require an owned regular file with mode 0600, 0644 or 0664. Exact UTF-8, LF-terminated source lines, hunk positions, lengths and context must match. The event limit is 128 KiB of serialized changes. Input and output files are bounded to 1 MiB. An edit replaces the inode and preserves ordinary mode bits only. Extended attributes and ACLs are not copied.

## Publication boundary

The worker keeps the prepared bytes and pinned descriptors private. It rechecks the turn, item, typed RPC ID, live request, checkout ancestry, assignment, profile, project and session. Superseded, withdrawn and consumed requests cannot be applied again. Publication holds the project database and exact coordinator issuance guards. No additional writable roots or provider permissions are granted.

Council writes only an anonymous Linux `O_TMPFILE` in the pinned checkout root. It publishes direct creates with a non-replacing link. Edits open the preimage read-only. Nested parent and file lookup use `openat2` with BENEATH, NO_SYMLINKS and NO_XDEV. The parent descriptor must match the reviewed identity. The staging name and cleanup stay in the pinned root.

Nested publication runs on a fresh OS thread under no-new-privileges. A Landlock rule on the checkout descriptor permits regular file creation, file removal and cross-directory reference within that checkout. The thread reopens and compares the intended parent, then renames from the fixed root into the pinned directory. The cross-directory rename puts the kernel access check inside the filesystem rename lock. A descriptor to a directory moved outside the checkout cannot by itself authorize publication. Creates use `RENAME_NOREPLACE`. Edits use `RENAME_EXCHANGE` and check both identities and contents after exchange. Rollback uses the same restriction. Council never follows a replacement link to write bytes.

Edits require Linux read leases on x86-64 or AArch64. Council probes the original before linking the staging name. An existing writable descriptor or unavailable lease prevents exchange. After exchange Council acquires a fresh read lease on the displaced original and repeats identity and content checks. It checks for a lease break before unlinking and holds the descriptor through cleanup. An open writer prevents acquisition even if it has yet to write. On conflict Council attempts to restore the original and retains both visible inodes because a second writer may have opened the replacement. Inspect the target and the hidden `.council-patch-*` entry at the worktree root before committing or retrying. Never blindly stage a recovery entry.

The boundary is the pinned checkout. Landlock cannot freeze the exact spelling of paths inside it. Concurrent renames within the same tree, subsequent moves by other writers and crashes are not transactional. A failed exchange or recovery can leave a transient replacement or hidden staging entry. Inspect the worktree after an error.

## Scoped policy integration

This branch exposes `projects::file_approval::policy::Evaluator` through `AppState.file_policy`. The standalone build has no T12 evaluator. An existing or unreadable permissions file disables legacy delegation. A worker launched with a blocked policy stays blocked even if the file disappears. An installed evaluator never falls back to legacy on an error.

For T12 at `d799edd0d66cf0883a56154fa08d8ab0a5894db0`, install a trusted evaluator when constructing AppState, before launching workers. Implement the three methods using the following calls.

| Method | T12 call |
| --- | --- |
| stamp | `routine::stamp(st, worker)` |
| with_current | `routine::with_current(st, &worker.id, stamp, commit)` |
| permits | `routine::permits(st, worker, routine::Request::File { tool: request.tool, path: &request.path })` |

The adapter captures the worker launch stamp. It checks eligibility at coordinator disclosure and answer time, then evaluates again under the policy save guard after the provider refusal. It supplies the verified relative path, exact workspace and either Write for creation or Edit for update. Keep T12’s coordinator session checks and same-issuance revocation guard. The coordinator’s grants cannot substitute for the worker’s. Acquire the policy guard before the database and MCP registry locks. Release temporary store reads before calling the publication callback. The scoped regression uses a fixture implementation of this contract. The combined T12 build still needs integration testing.

## Devices and scratch

T15 at `a8d59e454de99b98d6f483e84aa072b7bb4a5094` provides private scratch as a per-process tmpfs at `/var/tmp`. Host paths cannot identify that mount. Safe support would require a trusted publisher in the worker namespace tied to its mount identity and lifetime. SSH and cloud workers would likewise need enforcement on the device holding the checkout. The host never maps those paths to local storage. Legacy scratch, standalone folders, remote and read-only seats are unsupported. Preserve T15’s launch-time checkout and namespace checks during integration.

## Validation

Run `cargo test --lib managed_ -- --nocapture` using isolated fixtures. Check the output for the explicit Landlock SKIP line. The harness counts an early return as successful. On a kernel without ABI 2, the preimage, parent replacement, symlink rejection, fail-closed behavior and direct publication tests still run. Positive nested creation, editing, replay and the stale-directory kernel rename test require Landlock. A passing harness total alone does not verify those operations.
