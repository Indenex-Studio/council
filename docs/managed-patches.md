# Council-managed Codex patches

Council can publish one verified **new file directly in the assigned checkout root** at a time. Managed edits are disabled for owners and coordinators. An edit can still be inspected and denied. The owner or an authorized coordinator can approve the live evidence once. The provider receives a decline before publication so it cannot apply a duplicate change. A broken pipe prevents publication. Codex may describe the request as denied even when Council published the file. Inspect the result before retrying.

## Provider confirmation

Council retires the live review before writing the refusal. It watches the same ordered stdout stream while the write is pending. An intervening frame vetoes publication, even if a matching completion follows later. A partially written JSON response must finish once or the connection must close. The write timeout is five seconds.

After delivery the next event must be a terminal `item/completed` notification within three seconds. It must identify the same thread, turn and file-change item, have status `declined`, and reproduce the exact original changes. A bare `serverRequest/resolved`, a different patch, a missing field, any unrelated event, timeout or EOF prevents application. The observed event still goes through normal processing after retirement. The provider's terminal item closes the proposal. Policy, request and filesystem checks run again before publication.

This depends on an ordered provider stream and definitive terminal item semantics. A provider that sends a resolution first or omits the terminal changes cannot use managed publication. Fake-server tests cover an oversized refusal blocked in a real pipe and a withdrawal or replacement before completion. Real provider ordering has not been validated.

## Supported creates

Only a local, writable Codex worker in its assigned Council Git worktree is eligible. The MCP tool accepts the current request ID. Council takes the path, operation and contents from the verified pending event. A verified card can still be denial-only. Look for `fileChange.managed` on the live card.

| Contents | Lowercase extensions | Location |
| --- | --- | --- |
| Documents | md, txt, rst | Worktree root |
| Source | rs, ts, tsx, js, jsx, svelte, py, css, go, c, h, cpp | Worktree root except build.rs |

Every component is checked case-insensitively against protected instruction names including `COORDINATION.md`, `AGENTS.md`, `AGENTS.override.md`, `CLAUDE.md` and `CLAUDE.local.md`. These requests cannot become verified evidence for either creation or editing.

Nested creates and all edits are disabled on every kernel, including kernels with Landlock. This excludes nested documentation, source and test fixture publication. A verified diff alone cannot enable publication. Unsupported kernels, filesystems or syscalls fail closed. No directories are created. The adapter rejects hidden components, Git and agent metadata, several sensitive name patterns, moves, removals, multiple targets, symlink traversal and multiply linked inputs. Extension checks do not establish content safety. Inspect the entire diff, particularly source code that could run during a later build.

Creates use the complete proposed text and mode 0600. The event limit is 128 KiB of serialized changes. Edit requests have no managed publication capability or scoped policy request, even if the diff is verified and policy would otherwise allow editing.

## Publication boundary

The worker keeps the prepared bytes and pinned descriptors private. It rechecks the turn, item, typed RPC ID, live request, checkout ancestry, assignment, profile, project and session. Superseded, withdrawn and consumed requests cannot be applied again. Publication holds the project database and exact coordinator issuance guards. No additional writable roots or provider permissions are granted.

Council writes only an anonymous Linux `O_TMPFILE` in the pinned checkout root. Direct creates link that inode without replacement. Failure before linking closes the descriptor without touching any named entry. A successful direct create leaves no staging name.

The sole publication syscall is `linkat` with `AT_EMPTY_PATH` using the still-open anonymous file and the pinned root directory. No pathname selects the source. The new entry must be absent. This assumes a trusted Council process with private descriptors. It does not protect against an actor that can access Council's process memory or duplicate its descriptors. A successful save by another writer after publication is outside this operation.

## Cleanup and recovery

A named stage would allow another writer to replace the source inode or modify its bytes before rename. Landlock constrains location and cannot bind that name to the reviewed contents. Council has removed the nested rename path. It never creates, consumes or deletes a named staging entry. If linking fails, Council reports a failure and closes the anonymous file. A competing target stays in place. There is no rollback, automatic retry, or fallback to a provider write.

Old `.council-patch-*` entries from previous versions may contain another writer's work. Inspect them individually before committing. Council does not assume ownership of those names.

See [Safe editing requirements](managed-edit-design.md) for a possible future implementation and its acceptance criteria.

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

Run `cargo test --lib managed_ -- --nocapture` using isolated fixtures. The two staging regressions substitute a different inode and change bytes in place at the same length. Their synthetic controls demonstrate successful pathname renames of the tampered data. The production direct create links the original anonymous inode with the reviewed bytes. The nested request has no publication capability and cannot be flattened to its basename.

The former Landlock transfer is removed. Tests cover unconditional nested denial, including checks at policy and publication boundaries. There is no positive nested or Landlock publication test in this configuration. Shutdown regressions cover closed channels and a paused publication with a fake worker. The removal timeout returns an error and preserves the thread and worktree.
