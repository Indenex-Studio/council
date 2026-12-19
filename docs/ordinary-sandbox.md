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

Next, test one read-only synthetic worker calling a single trusted Edit tool.
Require the actual provider to expose that tool without ambient workspace
writes before integration. Pass the tool an exact preimage and replacement,
use T12 and T13 on the same operation and acquire descriptors beneath a pinned
root without following links. Run only on an exclusively controlled disposable
checkout, with private scratch and no other writer. Test a competing rename,
hardlink, open writer, revocation and worker termination before enabling any
publication. Without enforced writer exclusion or a conditional filesystem
commit primitive, keep shared checkout edits disabled. Never fall back to
unrestricted provider acceptance.
