# Enrollment compatibility fixtures

## Backup and restore safety

Run only this fixture with `python3 -B scripts/verification/enrollment/restore.py`.
It uses these Studio Git objects from the local checkout.

| Input | Git commit |
| --- | --- |
| T198 unsafe control | `9c58a291d852981e1e9ef89efa386f35f550998a` |
| T208 | `a9df37bc431aa19351099d81f505859add44f72c` |

The runner also reads the current T198 checkout. It requires the cached Rust
dependencies listed below plus tempfile, libc, findmnt and executable, writable
tmpfs at /dev/shm. It compiles selected Rust sources and uses synthetic files
in a private RAM directory. It runs no Git transports, app or provider.

### Production paths

* Manual and scheduled backup and sync push use `backup_now → export →
  Store::snapshot_to`. VACUUM writes outside the clone. Only a sanitized
  snapshot enters it. The open store retains its consent, tickets and queue.
* Manual restore and taking the other side of a sync conflict use
  `prepare_restore` in backup.rs. Startup calls `apply_pending` before
  opening the store. Automatic `sync_on_start` also calls `apply_pending`
  after staging a checkout with the sync marker.
* Both imports use `restore::install`. It copies the pending database, runs
  sanitation and host migration on the private copy, stages settings and
  records reversible file moves. It retains an independent prior DB copy and
  replaces the main file before finalizing sync state. A failed rollback retains staging directories
  for manual recovery. This assumes a closed database and local filesystems
  supporting hard links and same-filesystem renames within each root.

### Coverage

The runner compiles the actual snapshot method, sanitizer, host migrations,
installer and T208 queue queries. It supplies a settings writer for the
installer. A successful queue claim only updates a synthetic SQLite row.

| Case | Expected behavior |
| --- | --- |
| Ordinary startup | T208 vetoes pending and spent drafts. An unsent control remains claimable once. The pinned old sanitizer reproduces lost vetoes on v23 and v24. |
| Export and import | Quarantine all queued cloud workers before clearing authority in one transaction. Even a previously stripped snapshot cannot prove delivery stayed pending. Local queue entries, historical PR/session state and outbox history survive. Reopening or opting in again cannot revive spent or unused tickets. |
| Layouts | Repeat preparation on v22–24 with legacy tickets, stripped or absent tables and monitor variants. Cover pre-cloud v8 and pre-phase v19. Standalone T198 rejects monitor-only v20 before installation. T208 repairs that layout. |
| Interruption | Exercise ignored quarantine and both ignored deletes, aborted writes, failed T198 and T208 upgrades, settings and media errors and failed final rename. Manual and sync installation failures preserve original and pending database bytes. Retry succeeds after removing the fault. |

### WAL and abrupt exits

Run only these checks with
`python3 -B scripts/verification/enrollment/restore.py --wal`.
At `96c53daa`, exiting after moving the WAL exposed a stale main file with
an already spent ticket still pending. The old installer also accepted
active readers and writers. The installer now rejects any journal, WAL or
SHM on either side, and holds Linux OFD locks against SQLite's Unix VFS
through publication. A failure to take either lock stops installation.
Leave sidecars with their database for SQLite recovery.

The focused runner uses real WAL commits and child processes in tmpfs.
It tests export with an uncommitted writer, refusal with open transactions
and orphan sidecars, normal SQLite recovery followed by retry, and exits
after successful renames through database publication. The ignored worker
is invoked explicitly in child processes. The harness inserts exit points
in memory. The prior database must remain independently readable, and any
published database must have no consent, tickets or queued cloud launches.

### Interrupted media and settings recovery

Run only these windows with
`python3 -B scripts/verification/enrollment/restore.py --recovery`.
At `cdaa061f`, exit after the settings rename could expose new settings
and media with the old database. The harness compiles both startup checks
from lib.rs and the production installer. It exercises child exits during
project files, artifacts, settings, database and sync-state publication,
failed state publication, clean rollback and marker retirement.

The installer publishes `restore-incomplete` under the Council data root
before moving files. Desktop startup checks it before loading settings and
again before opening the store. A remaining marker blocks startup, pending
restore and sync. No recovery path is executed from the marker contents.
An interruption just after publishing all files can still require inspection.

**Manual recovery** — Keep Council closed. Preserve the current data and
config roots, the previous data folder, pending checkout and both staging
folders listed in the marker. Some files may still be in their original
locations. Inspect the staged `previous`, `previous-sync` and `consumed`
folders as applicable. Reconcile one consistent database, settings, media
and backup state, including the sync base. Set aside any pending checkout
to prevent replay. Only then archive the marker outside the data root.
An older interruption predating this marker cannot be detected reliably.

No device power loss, Git checkout, settings serialization, full app
startup or double filesystem failure is simulated. The
combined host must retain T208 recovery and append enrollment after v24.
No new migration number is assigned here.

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
   before deleting draft rows. T198 now quarantines the cloud queue before
   deleting drafts. T208 still needs its ordinary startup vetoes.
   Verify the same guarantees during final application integration. Keep consumed
   tickets spent and ordinary publication available while opt-in is disabled.

The combined migration, real review-policy routing, atomic final claim and
restore/recovery ordering remain integration gates. No shared source or CI
configuration is changed by these fixtures.
