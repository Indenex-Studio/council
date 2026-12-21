# Rollback and reactivation replay

An offline regression sequence for the shadow eligibility pilot. It asks one
question the isolated cases do not: after a shadow-ready prediction is
contradicted by authoritative CI (a false accept), does the confirmed failure
still hold once the process has restarted, shadow evaluation has been rolled
back, and someone tries to switch it on again for the same or a changed
revision?

Every step runs in a new operating-system process (the test binary starts
itself again), so only the two SQLite files carry state from one step to the
next. Decisions come from `eligibility::evaluate` and `record_failure` over the
real `eligibility_store::EligibilityStore`. Neither module is copied or
changed; `harness.rs` includes them from `src-tauri/src/optimization`.

This crate is test-only. It registers nothing with the desktop app, contacts
nothing, starts no workers, and is not part of CI. A passing run supplies no
approval. The host view is synthetic, so these tests do not establish that a
live coordinator supplies authenticated inputs.

## Running

From the repo root on Linux, with Rust, Cargo, a C toolchain for bundled SQLite
and a populated Cargo cache:

```sh
cargo test --manifest-path scripts/verification/rollback-replay/Cargo.toml --locked --offline
```

Expect 31 passed and 1 ignored (the child-process entry point). Six tests are
new here (`replay::`). The other 25 are the modules' own unit tests, compiled
in because the modules are included whole; `scripts/verification/eligibility-review`
already runs them.

Scratch files go to a new folder under `/dev/shm`, removed afterwards. Set
`ROLLBACK_REPLAY_SCRATCH` to an existing folder on a real disk to use that
instead.

## What the sequences check

| Test | Sequence | Must hold |
|---|---|---|
| `false_accept_stays_latched_through_rollback_restart_and_reactivation` | predict, CI fails it, roll back, switch on for the same revision, then for a new commit, moved base, new policy and plan, another branch, another worker; redeliver; toggle again | The scope is disabled in both files. Every later decision keeps or demands existing CI. Rollback writes nothing. The contradicted prediction stays on record. Another enrolled project can still be predicted. |
| `failure_confirmed_while_rolled_back_survives_restart_and_blocks_reactivation` | predict, roll back, the failure for the original revision arrives while off and after the branch moved, restart, switch on | The failure is recorded against the original target and blocks the same and changed revisions. |
| `failure_cut_short_by_a_crash_blocks_reactivation_until_redelivered` | predict, the process is aborted between queuing the failure and committing it, restart, roll back, switch on, redeliver | Until redelivery no revision in the scope can be predicted (`Blocked(Storage)`); the other project is unaffected; redelivery latches the scope. |
| `failure_without_a_prior_accept_blocks_only_its_own_revision_until_a_false_accept` | a never-predicted revision fails while rolled back, switch on, a changed revision is predicted and then fails | Without a false accept only the failed revision is blocked. The first contradicted prediction latches the scope, including the earlier revision. |
| `missing_journal_at_reopen_yields_no_prediction_and_keeps_a_new_failure` | predict, then reopen with the journal missing, then an empty file in its place, then a correctly laid out journal with no rows; roll back; CI fails the revision while the journal is missing; the intact journal returns; redeliver | Every observation of the same revision, changed revisions and the other project is `Blocked(Storage)`. No file is created in the journal's place and the registry is not written by observations. The failure is queued in the registry and latches the scope once redelivered. |
| `dependencies_match_the_desktop_lockfile` | compare `Cargo.lock` here with `src-tauri/Cargo.lock` | Every locked dependency has the desktop app's version and checksum. |

"Existing CI retained" means the evaluator never answers `ShadowReady` for the
scope after the failure is confirmed: each answer is `RequireExistingCi(..)` or
`Blocked(..)`. The repository's CI workflows are neither read nor changed.

## Not covered

- A crash between the transition's commit and its acknowledgement. The store's
  own tests cover it in one process (`lost_ack_…`, `late_failure_fences_…`);
  reaching that point from a separate process needs the store's private steps.
- A journal rewound to an older copy or with rows removed. The store's
  `missing_rewound_or_truncated_…` test covers those in one process. Here the
  journal is only missing, empty or without any rows.
- Power loss. `/dev/shm` is memory-backed; the aborted child loses its process,
  not the page cache.
- Restoring the registry and journal together to an older pair. The store
  documents that it cannot detect this.
- Review rules, receipts, approvals and proposals, which
  `eligibility-review` exercises.

## Recorded runs

`scripts/verification/results/t426.json` lists the runs made while writing
these tests, with the tested commit, commands, exit status and counts.

## Source snapshots

Written against these files at main `dc4386a65a5c7c6593cad8f66108d96a8818a622`,
unchanged from `a9dba64519d12f5445422a5fae8c37c4c12ca586`:

- `eligibility.rs`, git blob `b9050610d609822c01a855e45ec354589fac88fe`
- `eligibility_store.rs`, git blob `ded11617d12d3e651cfeabad3ac27190ef8ed658`
