# Council-managed Codex patches

Council can publish one verified **new file** at a time. Managed edits are disabled for owners and coordinators. An edit can still be inspected and denied. The owner or an authorized coordinator can approve the live evidence once. The provider receives a decline before publication so it cannot apply a duplicate change. A broken pipe prevents publication. Codex may describe the request as denied even when Council published the file. Inspect the result before retrying.

## Provider confirmation

Council retires the live review before writing the refusal. It watches the same ordered stdout stream while the write is pending. An intervening frame vetoes publication, even if a matching completion follows later. A partially written JSON response must finish once or the connection must close. The write timeout is five seconds.

After delivery the next event must be a terminal `item/completed` notification within three seconds. It must identify the same thread, turn and file-change item, have status `declined`, and reproduce the exact original changes. A bare `serverRequest/resolved`, a different patch, a missing field, any unrelated event, timeout or EOF prevents application. The observed event still goes through normal processing after retirement. The provider's terminal item closes the proposal. Policy, request and filesystem checks run again before publication.

This depends on an ordered provider stream and definitive terminal item semantics. A provider that sends a resolution first or omits the terminal changes cannot use managed publication. Fake-server tests cover an oversized refusal blocked in a real pipe and a withdrawal or replacement before completion. Real provider ordering has not been validated.

## Supported creates

Only a local, writable Codex worker in its assigned Council Git worktree is eligible. The MCP tool accepts the current request ID. Council takes the path, operation and contents from the verified pending event. A verified card can still be denial-only. Look for `fileChange.managed` on the live card.

| Contents | Lowercase extensions | Locations |
| --- | --- | --- |
| Documents | md, txt, rst | Worktree root or under docs, src, tests, fixtures |
| Source | rs, ts, tsx, js, jsx, svelte, py, css, go, c, h, cpp | Worktree root except build.rs, or under src, tests, fixtures, src-tauri/src, src-tauri/tests |
| Fixture data | json, jsonl, csv, xml | Under fixtures, tests/fixtures, src-tauri/tests/fixtures |

Every component is checked case-insensitively against protected instruction names including `COORDINATION.md`, `AGENTS.md`, `AGENTS.override.md`, `CLAUDE.md` and `CLAUDE.local.md`. These requests cannot become verified evidence for either creation or editing.

All parent directories must exist. Every nested target also requires Linux Landlock ABI 2 or later and successful restriction of the publication thread. Unsupported kernels, filesystems or syscalls fail closed. No directories are created. The adapter rejects hidden components, Git and agent metadata, several sensitive name patterns, moves, removals, multiple targets, symlink traversal and multiply linked inputs. Extension checks do not establish content safety. Inspect the entire diff, particularly source code that could run during a later build.

Creates use the complete proposed text and mode 0600. The event limit is 128 KiB of serialized changes. Edit requests have no managed publication capability or scoped policy request, even if the diff is verified and policy would otherwise allow editing.

## Publication boundary

The worker keeps the prepared bytes and pinned descriptors private. It rechecks the turn, item, typed RPC ID, live request, checkout ancestry, assignment, profile, project and session. Superseded, withdrawn and consumed requests cannot be applied again. Publication holds the project database and exact coordinator issuance guards. No additional writable roots or provider permissions are granted.

Council writes only an anonymous Linux `O_TMPFILE` in the pinned checkout root. Direct creates link that inode without replacement. Failure before linking closes the descriptor without touching any named entry. A successful direct create leaves no staging name.

Nested creates require an existing pinned parent. Council resolves it with `openat2` using BENEATH, NO_SYMLINKS and NO_XDEV. A fresh OS thread under no-new-privileges applies a Landlock rule limited to the checkout. It checks the parent again and uses a cross-directory `RENAME_NOREPLACE` from the checkout root into the pinned directory. This places the kernel access check inside the filesystem rename lock. A successful rename consumes the staging name. The adapter checks the result and never opens the destination for writing.

## Cleanup and recovery

Linux does not provide an atomic unlink conditioned on the inode Council reviewed. A read lease cannot prevent a name from being replaced. Council therefore performs no named deletion on either success or failure. The former edit exchange would have left a displaced original needing unsafe cleanup, so managed edits remain disabled. This applies to both owner and delegated approvals at every depth. If an editor atomically saves a new inode at the target, Council never exchanges names to restore an earlier version. A failed final create check reports a conflict and leaves the editor’s save at the visible target, even when the saved bytes match the proposal. There is no fallback to a provider write.

If a nested transfer or post-publication check fails after staging, Council expires the request and reports that automatic cleanup was unsafe. Inspect the target and any `.council-patch-*` entry at the checkout root before retrying or committing. The staging name may point to another writer’s file, or the writer may already have moved it. Do not blindly delete or stage it. A concurrent rename within the pinned checkout can still change which name refers to an inode. A failure does not establish whether publication occurred. There is no automatic rollback or retry.

## Scoped policy integration

At build time `src-tauri/build.rs` detects T12's local `permissions/Cargo.toml` and sets `council_t12`. With that crate present, AppState installs the production adapter for `projects::routine`. An incompatible or partial API fails compilation. Without the crate, the standalone build blocks coordinator file decisions. An owner may still review eligible creates. Missing grants, unreadable policies, legacy stamps and missing evaluators never confer delegated authority.

The integration fixture uses T12 commit `436f8da7b91927b214d965a9be7903ce297de4e9` with the following adapter calls.

| Method | T12 call |
| --- | --- |
| stamp | `routine::stamp(st, worker)` |
| with_current | `routine::with_current(st, &worker.id, stamp, commit)` |
| permits | `routine::permits(st, worker, routine::Request::File { tool: request.tool, path: &request.path })` |

The adapter captures the worker launch stamp. It checks eligibility at coordinator disclosure and answer time, then evaluates again under the policy save guard after the provider refusal. It supplies the verified relative path, exact workspace and Write for creation only. Keep T12’s coordinator session checks and same-issuance revocation guard. The coordinator’s grants cannot substitute for the worker’s. Acquire the policy guard before the database and MCP registry locks. Release temporary store reads before calling the publication callback. The isolated integration build used the real T12 permissions crate and routine module, its cloud profile check and workspace helper, and T13's existing command classifiers and MCP issuance registry. It did not merge the T12 desktop UI, cloud runner or MCP registry. Run `cargo test --lib managed_production` in the combined checkout. The scoped create and revoke test only compiles with the T12 adapter. It uses temporary grant storage and a fake provider. Other lifecycle tests explicitly install a limited fixture evaluator.

## Shutdown and revocation

Every delegated answer including a refusal carries a weak reference to the exact coordinator issuance. Dispatch checks the current registry, seat and project. Rotation for the same seat invalidates the previous issuance. A file decision also requires the current worker policy.

Local and cloud supervisors retain the worker registration through synchronous publication, process reaping and final status handling. A closed command channel does not prove termination. Removal waits up to five seconds and returns an error on timeout. The final registration check and removal exclude concurrent registration. An unconfirmed process exit leaves removal blocked. This protects against Council's own active worker and publication thread. It cannot establish termination of a detached external process or a remote cloud job.

## Devices and scratch

T15 at `a8d59e454de99b98d6f483e84aa072b7bb4a5094` provides private scratch as a per-process tmpfs at `/var/tmp`. Host paths cannot identify that mount. Safe support would require a trusted publisher in the worker namespace tied to its mount identity and lifetime. SSH and cloud workers would likewise need enforcement on the device holding the checkout. The host never maps those paths to local storage. Legacy scratch, standalone folders, remote and read-only seats are unsupported. Preserve T15’s launch-time checkout and namespace checks during integration.

## Validation

Run `cargo test --lib managed_ -- --nocapture` using isolated fixtures. Check the output for the explicit Landlock SKIP line. The harness counts an early return as successful. On a kernel without ABI 2, the preimage, parent replacement, symlink rejection, fail-closed behavior and direct publication tests still run. Failure tests inject an unsuccessful transfer after linking a real staging inode. They exercise replacement with another file, symlink substitution, removal by rename and an unchanged staging entry. Positive nested creation, replay and the stale-directory kernel rename test require Landlock. A passing harness total alone does not verify those operations.
