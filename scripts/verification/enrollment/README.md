# Enrollment compatibility fixtures

## Backup and restore safety

Run only this fixture with `python3 -B scripts/verification/enrollment/restore.py`.
It uses these Studio Git objects from the local checkout.

| Input | Git commit |
| --- | --- |
| T198 | `9c58a291d852981e1e9ef89efa386f35f550998a` |
| T208 | `a9df37bc431aa19351099d81f505859add44f72c` |

The runner requires the cached Rust dependencies listed below, `findmnt` and
writable, executable tmpfs at `/dev/shm`. It creates a private temporary
directory there for the compiler output, snapshots and staging copies.
It never opens Council data or runs the other suite. No fetch, provider
launcher, GitHub transport or app restart is part of this runner.

The tests use T208's schema migrations, orchestration schema, startup queue
checks and real `claim_cloud_queue` SQL. A successful claim here only updates
a synthetic SQLite row. T198 supplies the consent schema, ticket queries and
`sanitize_snapshot`. The staging order and extra quarantine are **fixture-only**.

| Case | Expected behavior |
| --- | --- |
| Recovery control | From v22 or standalone T198 v23, T208 vetoes both pending and spent drafts at v24. A genuinely unsent control remains claimable exactly once on ordinary startup. |
| Unsafe ordering | Sanitizing first removes the draft evidence. Both previously authorized workers pass the launch claim on the synthetic v23 and already-v24 paths. This test passes by reproducing the hazard. |
| Staged restoration | For v22, v23 and v24 backups with and without prior sanitation, preserve existing vetoes and hold every remaining imported queued cloud launch. Remove all epochs and tickets, including consumed and unbound legacy rows. Reopening or opting in again cannot restore the ticket. Local queue entries, historical PR/session state and outbox history survive. |
| Interruption | Abort the v24 migration, roll back the queue quarantine, interrupt deletion between drafts and consent, or stop just before installation. The backup and previous destination remain byte-identical. Retry from the untouched backup succeeds. |

**Integration gate.** A snapshot cannot establish that a queued worker stayed
unsent after the snapshot was taken. Recovery must see prior draft evidence
before it is erased. Already-sanitized exports and already-v24 snapshots also
need a restore-time guard. This fixture chooses to quarantine all residual
imported cloud queue entries for reconciliation, leaving ordinary startup
unchanged. The host still needs to apply a safe restore policy for both manual
restore and sync. The test swaps closed single-file copies in RAM. It does
not exercise the application's filesystem swap, WAL sidecars, media, settings,
power loss or process restart.

## Original review and enrollment fixtures

| Input | Git commit |
| --- | --- |
| T198 | `95a02eb61317e3a110ed6c006375ec88bae391ed` |
| T208 | `b0e71c48ea7da903ec8c363cd1afb5ce482511ef` |

Run `python3 -B scripts/verification/enrollment/run.py` from the repository.
Both objects must already be local. The script reads pinned sources with
`git show`, disables lazy fetch and uses cached Rust libraries in
`src-tauri/target/debug` (override with `COUNCIL_DEBUG`). It needs Python 3,
Git, rustc, a linker, and matching cached anyhow, rusqlite, serde, serde_json
and uuid rlibs. It does not invoke Cargo. Compilation and a single serial run
have 45 and 15 second limits. Temporary output and the synthetic SQLite copy
are confined to a disposable directory here.

The runner compiles T208's schema, store project and sign-off modules,
reviewer eligibility and critical vote counting alongside T198's ticket store
and remote target comparison. The small store adapter uses synthetic accounts,
a fixed clock, local threads, strict cross-provider policy and explicit critical
review checks. No GitHub transport, mutation, promotion or worker process runs.
No ticket is claimed. The planner, desktop, full backup swap, background loop
and combined transaction are outside this harness.

## Reading the seven results

These are pinned behavior checks. Some **pass by reproducing a gap**. They do
not certify that an integrated enrollment claim is safe.

| Fixture | Expected observation |
| --- | --- |
| Stale second critical vote | T208 rejects a quorum of one. Its latest-item checkpoint and T198's pending-ticket comparison still match individually. |
| Same SHA, new latest pass | Quorum holds. The old confirmation fails the checkpoint and the replacement ID fails the original ticket comparison. |
| Same SHA, fallback quorum | After an earlier vote goes stale, a third account keeps the count at two. Both latest-only comparisons still match. |
| Moved branch | Reject a different branch, a changed ref target with unchanged PR metadata, and a changed head and ref together. |
| Opt-in off | Ordinary publication records the synthetic draft without a ticket. Cycling consent cannot revive an earlier epoch. |
| Restored backup | A pre-cancellation SQLite snapshot contains a pending ticket. T198 sanitation removes authority and preserves the PR URL. Fresh opt-in cannot replay the old epoch. |
| Legacy T198 v23 | T208 v24 quarantines a queued cloud worker with a prior draft. Repeating the T198 schema helper leaves the old pending ticket intact. |

## Requirements for combined integration

1. Keep T208's migrations 23 and 24 and their recovery logic intact. Append
   the enrollment migration after v24. Run T198's idempotent
   `store::auto_merge::ensure_schema` inside the migration transaction. Support
   clean databases, v22 with or without consent tables, v23 with T191,
   monitoring or T198 layouts, and v24 with or without consent tables. Preserve
   the monitor column, prior-run and prior-draft vetoes, and `UNSENT_LAUNCH`.
   Do not create enrollment tables before T208 detects the old v23 layout.
2. T198's ticket binds one review ID. T208's `critical_verdicts` returns
   success or failure without the identities. Capture and persist the exact
   required verdicts at confirmation, including item IDs, thread IDs, accounts,
   providers, assignment, branch and expected head. Bind visual approval when
   required. Expire legacy tickets lacking proof before background checks.
   Never promote an old ticket to the current review set.
3. Apply T208's `review_mode`, `critical` and `eligible_reviewer` at capture
   and final validation. Critical work requires two distinct eligible local
   read-only reviewers and accounts, separate from the worker. Enforce the
   cross-provider requirement for either applicable policy. Respect latest
   failures, invalidation and intervening revisions. A new same-SHA verdict or
   a substitute reviewer requires renewed confirmation.
4. Inside the same immediate transaction as one-shot ticket consumption,
   re-read the policy, worker reservation, destination, base, branch, consent
   epoch, complete confirmed vote set and sign-off. Use transaction-aware
   queries. T208's store helpers lock the connection themselves and its
   publication checkpoint only compares the latest review. A preflight count
   alone leaves a race. Independently verify both remote head fields, PR and
   branch identity and retain T198's readiness and protection checks.
5. Strip authority from exported and incoming snapshots before use. Preserve
   recovery evidence separately or quarantine contradictory queued workers
   before deleting draft rows. T198 sanitation deletes those rows and T208
   uses them to veto relaunch. The restore suite above exercises this ordering in isolation.
   Verify the same guarantees during final application integration. Keep consumed
   tickets spent and ordinary publication available while opt-in is disabled.

The combined migration, real review-policy routing, atomic final claim and
restore/recovery ordering remain integration gates. No shared source or CI
configuration is changed by these fixtures.
