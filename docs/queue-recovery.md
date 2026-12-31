# Worker completion and queue recovery

T226 continues T208 at `c81fa71ebee4474e4825c4aab193451416acbbfe`. Both module files match the contract pins below.

| Module | Pinned commit | Git blob |
| --- | --- | --- |
| T276 `optimization/work_queue.rs` | `910991e6e0893223eee91ba737983fa012241627` | `04293b9fed2d5ce27e691f9c6b682c3e94aa609c` |
| T224 `optimization/handoff.rs` | `242a0ddf38694bd2a9c68400a8a1ec33345ffa1c` | `129f8903577322b4540e5409c5c76438a35e8543` |

The T276 queue module supersedes the T222 pin `696d83983cdf0ff23148abe962c760c20783c79a`. It adds the [removal and repair](#removed-workers) operations and makes `enqueue` refuse removed work. The T222 claim, send and completion operations named below are unchanged. Cloud overflow (`4c6ec08`) adds only `reassign_in`, which moves never-claimed queued work to another owner and provider; T276 was first pinned at `8fdde6e190ca473212d2bdad7d5bc819dd0d1adf` (blob `7ea465408bc376ed79a6ea8a46d01363fab4fda9`). `910991e` adds only `Host::reserves`, by which the host leaves rows that reserve nothing out of the 256-entry limit (see [Read limits](#read-limits)); before it, T276 was pinned at `4c6ec08226af3b9e7d822e11e4215110e14e2329` (blob `be1b6b2cb9a261ea24a7581199d17aef80bc0141`).

## Why ready work stopped

MCP persists a configured worker and its dependency IDs. T208 already checked the queue on a slot release or an explicit `done`. The status channel is volatile, some failed starts skipped it, and the heartbeat checked projects with coordinator seats for notes. It never revisited the global worker queue. In the baseline test at `bd27571`, dropping the status wake left two eligible workers queued through three full ticks. An explicit drain dispatched both.

Council requires explicit `done` for every prerequisite. A T222 parent also needs a verified result for its exact attempt. An ordinary turn ending, an interrupted session becoming idle, a failed start and a cloud receipt cannot do so. Failures and released slots prompt an immediate search for other eligible work. A coordinator can be busy or absent during admission.

## Host contracts

* **Admission** uses `init` and `enqueue` for new held assignments. The dispatcher merges T222 `queued_page` sequence order with unenrolled threads by update time and row ID. It resumes at the last examined position in each source. An abandoned unsent reservation goes to the tail. Under the worker registry lock the host checks `lookup` against the selected entry. One immediate SQLite transaction runs `claim_candidate_in` and saves `Entry::attempt()` with the expected worker generation. The host refreshes provider, owner, limit, routing, subscription and planner evidence, then rechecks the thread and the committed binding. Only `Ok(true)` from `begin_launch_candidate` permits the existing dispatcher to send. Local and cloud registration and delivery guards still apply.
* **Identity** uses the assigned account as the queue owner. The SHA-256 input digest covers the authorized assignment and planner facts. An output commit, provider receipt or reconnect generation cannot replace it. The explicit owner action checks the destination, exclusive branch ownership, current Git head, and applicable review and sign-off gates. Cloud work also requires a confirmed session. The host rechecks the original attempt, worker, latest evidence and freshly computed input digest inside an immediate transaction. Only T224 `RecordCompletion` permits `record_completion_in`. The worker status, queue transition and separate verified output SHA commit together. Only an applied transition signals a new completion. Both queued and incoming jobs check this result. A branchless or unverifiable T222 parent stays held for judgment even if the thread shows `done`. Direct T208 parents retain their explicit-close rule.
* **Recovery** uses `reconcile` to free a provably unsent reservation. A requeued task retains its attempt generation and can wait for a new assignment without triggering an unavailable-worker notice. A consumed send right with unknown delivery stays reserved for inspection. At startup and on every enabled 30-second tick, one global pass uses `entries_page` to check up to 32 records across all phases, including interrupted reservations. A separate position tracks up to 32 FIFO candidates with up to eight dispatch attempts. Ticks continue past held pages before inspecting project seats or notes. The configured interval still controls full project housekeeping.
* **Judgment** uses a per-project, per-owner sequence written with the worker status. T224 `catch_up` classifies the event inside the source transaction. The journal row, cursor and pending wake commit before signaling. Startup can recover an outstanding wake without another observation. A 75 ms timer groups notifications per project. An eligible coordinator consumes up to `PAGE_SIZE` (32) records with one timeline note. After revalidation, the host advances the delivery watermark and removes only the covered journal rows with the note. `Cursor::acknowledge` clears the exact saved wake only when its page is fully covered. A newer wake invalidates a stale write. A busy seat or a rollback leaves unconsumed rows for idle or heartbeat. A lost channel send after consumption leaves the note visible and cannot generate another automatic turn.
* **Unpublished work** uses T220 `projects/delivery_notices.rs` from `a090a9c1ed4a38742dbe18ae9b7c789d9f81aa4e`. Full housekeeping checks eligible local branches before opening the write transaction. A successful check records the summary and an optional digest of Git status. A verified clean result clears the finding. Failed Git checks leave it alone. The host rechecks the assignment and appends changed findings to the same journal. An insert trigger sets the pending wake in that transaction, including for retries.
* **Delivery receipts** bind fresh findings to the page's timeline note before cursor acknowledgment. Follow-ups, worker outcomes and Git findings can share a single coordinator message. Only a proven rejection before channel acceptance can requeue the matching Git findings. The retry reuses the timeline receipt and omits earlier worker outcomes. An ambiguous send stays consumed. No extra timer or worker launch path is involved.
* **Unconfirmed cloud launches** stay reserved even after their worker is removed. `optimization/holds.rs` lists them and lets the owner give up one at a time in Settings → Workers on the desktop. The request repeats the inspected project, worker, queue row, input revision, attempt, phase and worker generation. An immediate transaction rejects any difference, a replay or a worker that is still active here. It then deletes the queue row, keeps the send-once tombstone and records the decision in `optimization_acknowledged`. It proves no delivery, and cancels, resends and completes nothing. The remote work may continue. Dependents stay held, including when a listed worker is later marked done. No timer, MCP tool or paired device can call it. What such a launch holds does shrink by itself while its worker is listed: 45 minutes after its last change it gives up its slot and keeps only the files its task declared (`dispatch::reservation`). A launch that declared none then holds nothing. The row, its record here and the send-once rule stay.
* **Diagnostics** use T244 `optimization/dispatch_health.rs` from `38e6b636b01c7679382ea18e4a2953cea5f4e197`. Each enabled tick can read one page per project after the queue pass and before wakes. Sampling starts once the passes have covered the queue from head to tail.
  * Evidence comes only from the queue pass. If the eight-start budget runs out, the rest of the same page is checked with a claim that always rolls back.
  * The latest verdict for each worker is kept until a later visit replaces it or a whole cycle misses it. `held_tasks` and `unknown_tasks` describe that visit. `unknown_tasks` means the check ran without a verdict. `not_visited` means no pass has reached the worker yet.
  * `ready_but_idle` counts only workers confirmed by the current pass. Others appear in `ready_at_last_visit`, with their age frozen at that visit. The ready clock continues when a later visit confirms the same queue generation. It restarts after any other verdict or a failed pass. A hold that came and went between visits is not seen.
  * Totals are compared only between complete project scans. Ages, coverage and the split between the two ready counts never trigger a line. Changed totals go to the app's error output without project, task or owner identity. Nothing is sent to a coordinator or the desktop.
* **Off switch** uses the existing `heartbeat_minutes = 0` setting. A disabled fresh store creates no optimization tables. Legacy startup and slot-release behavior remains available for unenrolled workers. Enrolled work stays held while disabled. These tables use idempotent initialization without a numbered schema migration.

## Removed workers

* **Deletion** of a worker or project calls `retire_in` inside the same immediate transaction, before the thread rows and their launch evidence disappear. A failed or refused deletion rolls back both. Unfinished queue rows are removed, which frees their file scope and capacity. Rows already `done` are kept as they are. This also runs while the queue is disabled. A database without the queue table is left alone.
* **Tombstones** in `optimization_retired` keep the project, worker ID, definition, attempt generation, start count and phase at removal, plus a `held` flag. The first tombstone for a worker is never overwritten. `enqueue` refuses any worker that has one, so removed work cannot get a second send right. A tombstone is not a completion, and dependents of removed work stay blocked.
* **Repair** handles reservations left by versions that deleted only the thread. `repair_orphans` runs before every enabled admission pass, both on the heartbeat and on a slot release. Each pass retires at most 256 orphans in queue order. It writes nothing when none remain. An orphan that was only `queued` stays in the table. It holds no reservation and cannot launch.
* **Held rows** are sends that might have reached a provider. On deletion, this means a row in `uncertain` or `launch_unknown` whose cloud launch is in conflict, or was sent without a confirmed session. An orphan in either phase is also held, because its launch evidence is gone. The tombstone has `held = 1` and the queue row stays. It keeps reserving its files in its own project and counts toward the 256-entry limit, but uses no local worker slot. Repair records it once and then skips it. Council currently has no action to clear a held row.

## Explaining blocked work

`optimization/queue_explain.rs` is a read-only view of the prerequisites holding one queued task. Its host caller is `optimization/prerequisites.rs`, which adds `prerequisites` to the existing `read_worker` result for a queued worker. Thread state, generation, input revision, dispatched attempt and the saved result are all read in one SQLite transaction, without calling back into the store. A queued worker that has no queue entry, or a failed read, is reported as `unknown`. The explainer follows enrolled edges within one project and examines at most 256 tasks, setting `truncated` when more exist.

A queue row marked `done` does not satisfy a prerequisite by itself. The host supplies the current input revision, whether the worker thread is still done, its owner, generation and dispatched attempt, and the saved result row. The explainer applies the same match as `completion::satisfied`. A mismatch, a resumed worker or an absent result is `Unverified`. Evidence the host could not read, including an unknown input revision, is `Unconfirmed`. Both appear as blockers.

An empty, untruncated result covers enrolled prerequisites only. Admission also checks parents outside the queue, along with owner, approval and capacity, so never show an empty result as "unblocked" or ready.

## Read limits

Orphan repair reads at most 256 reservations per pass. Each enabled pass reads at most 32 records from each of the recovery, queued and legacy queries. The two candidate sources share one 32-position processing budget. Keyed admission counts the candidate once, all direct prerequisites and every other row that still reserves something, across projects: one whose worker was removed, or whose worker is still queued with an unconfirmed send. Exactly 256 entries fit. A 257th holds the job with a diagnostic. An open row of any other listed worker reserves nothing here, since the planner reads what that worker holds from its thread. Such rows are common: a finished worker whose result could not be verified keeps its row, so that its dependents stay held. Every finished cloud review does, because it has no branch on GitHub to verify. They are read, but neither count nor get in the way. Neither claim nor send uses the full-inventory `entries` or `inspect` operations.

New submissions still validate the entire changed project graph in `enqueue`. The existing planner and local capacity checks still read the thread inventory. Dependency expansion can traverse the whole prerequisite graph. The existing heartbeat enumerates projects and can read workers and their timeline items. SQL limits cap rows returned, while filtering and sorting may examine more rows. No fixed byte or elapsed-time bound follows from the page size.

## Production and fixture coverage

Production hooks are in MCP submission, worker status commits, the owner’s mark-done command, supervisor dispatch, coordinator idle, startup and heartbeat. The host reads the current branch and review state at explicit completion. Standalone T224 `BranchHead`, `Review` and `Reconcile` event streams are exercised in module fixtures only. There is no new publication, retry or approval authority.

The queue checkpoint ends at `4a0a3adf8554890a9f6bf5e7ee7efe1d2acf27c7`. The separate [opt-in review handoff](review-handoff.md) consumes the verified result of `optimization::completion::apply` inside `Store::finish_worker`. Only T224 `RecordCompletion` and T222 `Change::Applied` can produce that result. A generic status event alone is insufficient.

## Offline check

The offline harness checks both Git blob IDs and the host's targeted admission calls before generating files. To check a committed tree without building or changing the checkout, run `python3 -B scripts/orchestration-offline.py --check-queue-contracts HEAD`. Omit `HEAD` to check the working files. The historical rollback at `3d4293bb` must fail this check, and so must `da5caab9`, which still has the T222 queue module without tombstones. Update the approved source and blob IDs together only when adopting a superseding contract.

Use an isolated copy on RAM or the designated test volume with the pinned offline dependencies and the frontend Mermaid asset available. The headless harness exercises the real MCP and supervisor paths with fixture transports. It excludes native desktop startup and live provider access.

```sh
python3 -B scripts/orchestration-offline.py
cargo test --offline --manifest-path src-tauri/target/core/Cargo.toml --lib -- \
  queue_recovery mcp_spawn_local_cap mcp_spawn_held_cloud held_cloud_queue_reopens \
  --nocapture --test-threads=1
```

For a focused delivery check on the prepared headless target, use the following filters together in one test run.

```sh
cargo test --offline --manifest-path src-tauri/target/core/Cargo.toml --lib -- \
  projects::delivery_notices::tests:: queue_recovery::delivery_receipts:: \
  projects::heartbeat::tests::stalls_and_unpublished_work \
  queue_recovery::heartbeat_continues_past_held_page \
  queue_recovery::disabled_from_start_is_inert --test-threads=1
```

The earlier queue checkpoint registered both projects once across two restarts with zero duplicate registrations. A quiet tick with full housekeeping off recovered both missed wakes in 9.38 ms and 18.35 ms. Two successive explicit completions reached registration in 10.19 ms and 12.36 ms. These are single-run observations with synthetic workers.

The timing probes measure the interval from the post-commit `done` event or the start of the recovery tick to worker registration. They exclude waiting for the next heartbeat and provider response time. The two-project fixture checks FIFO order and counts duplicate registrations across three ticks.
