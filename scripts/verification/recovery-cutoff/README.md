# T234 Codex recovery cutoff

This directory carries a standalone incremental patch for Studio T234. Apply it once to the exact base below. The target tree excludes the fixture directory, the independent T226 dispatch patch and any merge of T228 history.

| Pin | Git object or digest |
| --- | --- |
| T234 commit | `3055e62015bcd7686d7fac1fcbf95819ca726515` |
| T234 tree | `c8ce42d206e8f5a384c4fb2a5bd834f85631ee74` |
| T228 port source | `9f95917d4fb2adc21bf3ad0b1bba5bbe80e236fa` |
| Resulting Git tree | `8b9ea08c0c7ce376368a465571acc2eae1607dbb` |
| `cutoff.patch` SHA-256 | `54fa1a2bba8da786666f8414a80e5bba77b5b5bc997d60f14610a515236d32ec` |

## Offline check

From the repository root, run `python3 -B scripts/verification/recovery-cutoff/verify.py`. This requires the T234 Git objects locally, Git and Python 3.11+ with SQLite JSON, RETURNING and serialization support. It uses a fresh RAM index, isolated Git objects under `/dev/shm` and an in-memory SQLite database. It leaves the checkout and refs alone. From this directory, `sha256sum -c SHA256SUMS` checks the fixture files.

The verifier checks the exact forward and reverse trees, changed paths and whitespace. It exercises the patched SQL with synthetic timestamps, two restart cycles, the scan-to-claim gap, seven silent workers and one healthy worker, three legacy histories, mismatched identities, one-time FIFO receipts, journal rollback, cutoff notices and late results. A local table witnesses the transaction boundary. The verifier does not run Rust, simulate the CLI reader or import T226.

For a prepared offline Rust harness, `selectors.txt` lists the six in-memory cutoff tests followed by related T234 regressions. The Python check and source review ran here. The Rust selectors remain unexecuted because no cached Rust toolchain was available.

## Port and behavior

The patch retains T234's launch and workspace modules, managed local cleanup, image support and send-ID replay checks. It keeps the interruption scan idempotent and reads pending restoration candidates separately when automatic recovery is enabled. The first eligible registration persists a 30-second deadline independent of progress age. Reopening cannot extend it. New launches, manual and idle sessions, Claude and read-only history have no automatic deadline.

Only a fresh matched turn start or identified provider item can confirm running work. A registration, local turn UUID, receipt alone, busy rejection and transport loss cannot. At cutoff, the exact generation, account, task, environment and pending deadline must still match. The monitor stops locally with unknown remote state. The planner retains unresolved reservations. There is no supervisor release, cleanup, automatic check-in, replay or relaunch. A local project notice covers the batch. Session, timeline, worktree and transport receipts remain intact.

The documented Codex CLI 0.178.0 contract in `docs/cli-notes.md` offers no passive cloud status, replay or exact remote cancellation. A healthy task without observable evidence may therefore lose its local monitor. The reader ends at cutoff. The late-result path can accept an already authenticated matching result for the same generation. It cannot fetch later output. A stream that has yet to finish identity or diagnostic checks stays unconfirmed.

## T226 integration boundary

The journal contract was read from Studio T226 `4a28bde38bdede390808875a9717a19c0de8e65f` and checked against its T234 dispatch fixture at `d8241f9b1d4e1aa55879348d0fd9af96153973b4`. T226 is excluded from this tree.

1. `projects/worker.rs::publish_terminal` passes the actual `Ctx::stream_turn` to `Store::commit_codex_terminal`. The receipt binds a local turn to its generation, destination and optional FIFO item. The ID is correlation data only. The reader validates task IDs through stdout EOF and resolves failure diagnostics before accepting a failed turn.
2. The sole callback runs after the guarded worker, monitor and FIFO writes and before the same immediate transaction commits. Its signature matches `optimization::notices::capture(tx, worker, turn)`. The worker is the raw updated row. The turn is `Some(stream_turn)` for a verified `idle` or `failed` outcome. A hook error rolls back every write. Duplicate or superseded terminal attempts cannot call the hook again. A late terminal preserves uncertain sends.
3. T234 supplies a no-op callback. In the combined host replace that one callback with the following adapter, using the store's existing enable flag under the writer lock.

```rust
|tx, worker, turn| {
    if ctx.st.store.handoffs.load(std::sync::atomic::Ordering::Acquire) {
        crate::optimization::notices::capture(tx, worker, turn)?;
    }
    Ok(())
}
```

4. Preserve `Ctx::status_committed` as the post-commit signal. Keep T226's normal transition path for other status changes. Never add a second terminal status write, independent journal call, dispatcher or model wake. A timed-out monitor is a local stop. It supplies no terminal event, verified completion, dependency clearance or review authority.
5. During later integration retain T226's existing `rebind_attempt` on non-create claims inside the same generation transaction. Keep the reservation for `codex_recovery_held()` workers in planner input, avoid treating passive working status as running evidence, and suppress duplicate interruption notices for cutoff-owned rows. Keep raw and derived thread views distinct during T226 identity checks. The marked-done and verified-output gates remain in force.
