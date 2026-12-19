# Ordinary edits under scoped policy

This Linux experiment is opt-in and has no production execution path. The managed
publisher still only creates eligible new files at the worktree root.

## Reproducing the probe

The test lives in `src-tauri/src/projects/tests/ordinary.rs`. On a combined
checkout with T12's permissions crate and routine adapter, T13's Pending verifier
and T15's projects::workspace module, run from src-tauri with an isolated test HOME
and TMPDIR and cached dependencies.

```
RUSTFLAGS="--cfg council_t15_fixture" cargo test --offline --lib projects::tests::ordinary::ordinary_scoped_sandbox -- --nocapture
```

Require one executed test. A standalone T13 build excludes this module.
The probe requires Linux namespaces, Bubblewrap with --bind-fd, /usr/bin/python3
and the Debian usr-merged library layout. It fails if the sandbox cannot start.
It creates a disposable Git repository, linked worktree, SQLite store and policy
directory. There is no model process.

The cloud run used a test-only source overlay with the production permissions
crate and projects/routine.rs from T12 436f8da7, its cloud profile and coordinator
workspace helpers, and the production portion of projects/workspace.rs from T15
c9e88645. T13 retained its command classifiers. This exercises those interfaces
independently of the combined application launch code.

## What the checks establish

* T12 routed three synthetic Edit inputs automatically. Its file evaluator
  rejected traversal, the outside path, a symlink and Git metadata. Read-only
  and revoked Edit grants failed. A separate Write grant allowed an in-tree
  create and refused /var/tmp/output. The native fileChange request still
  routed to the owner. The fixture never accepts that RPC.
* At these revisions T12 alone also authorized edits to AGENTS.md,
  AGENTS.override.md, COORDINATION.md, CLAUDE.md and CLAUDE.local.md. T13
  rejected all five independently. The fixture requires both checks.
* T15 verified the linked checkout, pinned the cwd and provided a private
  /var/tmp tmpfs. With just that wrapper a helper could open both AGENTS.md
  and a sibling sentinel for writing without truncating them. Its --dev-bind
  of / deliberately leaves access control to the inner program.
* A second Bubblewrap invocation mounted the synthetic tree read-only and
  bound three open regular files individually for writing. A fixed helper
  edited README.md, src/lib/value.rs and tests/unit/value.rs in place and
  wrote and read a transient artifact on the private mount. The kernel
  returned EROFS for the five instruction files, .git, the sibling and a
  symlink to it. No cards or events were produced. Revoking Edit prevented
  another dispatch with the captured stamp even with Write still active.
  Scratch is an ephemeral side effect of the fixture, without a separate
  T12 scratch capability or a host write grant.

## Production boundary and next experiment

Ordinary sandbox writes can happen without a per-file RPC. Council then has
no operation to authorize or revoke. A workspace-wide writable mount would
also expose protected instructions. Adding a writable root cannot close
either gap. The experiment uses a trusted static fixture with no concurrent
writers. Its checks and file opens are separate, file mounts permit arbitrary
in-place content changes, and a renamed inode can outlive its original path.
It does not support atomic-save editors or demonstrate safe concurrent
publication. The synchronous policy lock spans a short trusted helper only.
It cannot revoke a running session. No Landlock, device or live CLI behavior
is established here.

## Bounded worker prototype

The follow-up test is `projects::tests::ordinary::broker::ordinary_persistent_worker_and_child`.
Use the same combined build, set `FIXTURE_SYSROOT` to the installed x86-64
Linux Rust sysroot (the directory printed by `rustc --print sysroot`), and
filter for this test instead. It requires GCC, Git, Cargo with lockfile v4,
and nested user, PID, network and mount namespaces. Missing prerequisites
fail the test. No dependency download or live provider is involved.

The fixture uses the real T13 Codex streaming worker plan, initialize,
thread/start and turn/start messages, a read-only profile and T15's linked
checkout validation, pinned launch and temporary mount. A second Bubblewrap
namespace runs Python in place of the provider. It exposes the assigned
checkout and Git metadata read-only, an outside sentinel, read-only scratch
and system tools. The worker and a persistent subprocess attempt writes
with an intentionally permissive prompt. Both repeat the probes after
revocation, including through a retained read descriptor. Their direct
writes never depend on a model decision.

A test-only Rust dispatcher handles two synthetic tools over stdio. T12's
real save, route, permits and with_current APIs gate every operation with
the original worker stamp. The new interleaving invalidates the project
while an edit holds a writable descriptor, before the final with_current
guard. It requires that edit, a queued copy, another edit and another Cargo
test to fail while the same worker and child retain read handles. Linux
does not revoke an open descriptor on a policy change. The host checks
the stamp before writing and drops the handle on refusal. Once inside the
guard, a write or running command completes before revocation can commit.

* T12 Edit authorizes ordinary operations in a directory scope. It does
  not attest patch bytes. This fixture adds an independent host manifest
  of allowed single-line preimages and replacements, including a negative
  request with the correct preimage and arbitrary replacement. T13 checks
  the corresponding hunk and path. No native Codex patch is approved.
* The host reopens a read pin via /proc/self/fd for each write. A test
  swaps in an identical file between authorization and that open and
  checks both files remain unchanged. Hardlinks, stale text, traversal,
  symlinks and instruction files are also covered. The two Rust hunks
  are independent in-place writes. Atomic-save replacement and multi-file
  transactions are unsupported.
* Commands require a matching T12 command grant and one of four fixed argv
  vectors. Each uses a fresh T15 launch. Offline cargo build and cargo test
  get private writable tmpfs for Cargo home, target and temporary files.
  The compiled tests check the source change, scratch readback and denied
  writes. Git status --short and git diff --stat report the three changes
  without index updates. Git add is denied. Commit, branch and push are
  outside this probe. Fixture setup alone seeds a local Git commit.
  Builds requiring lockfile changes, network downloads or writes to the
  source tree cannot run here. Only scratch is writable during Cargo runs.

### Remaining integration limits

The test drives a dedicated stdio loop and fake tool protocol. It does
not establish live CLI tool support, the full Council worker supervisor
or provider sandbox behavior. No model gets the broker's file descriptors.
There is no production opt-in or fallback. The disposable checkout has a
single trusted writer. Pinning the inode cannot protect against another
host writer renaming or linking it during the write. Partial writes, crashes,
external writers and immediate cancellation of running commands remain
unverified. A real integration needs enforced exclusive checkout ownership
or conditional publication, a provider-supported tool boundary and lifecycle
handling before enabling edits. No device or remote behavior is inferred.
