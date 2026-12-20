# Worker completion and queue recovery

T226 continues T208 at `c81fa71ebee4474e4825c4aab193451416acbbfe`. Both module files match their owners' commits. T222's verified `7d1b4956` checkpoint added documentation and tests to `e3d4375f`, leaving production behavior unchanged. The selected descendant includes the atomic host operations and bounded candidate checks.

| Module | Pinned commit |
| --- | --- |
| T222 `optimization/work_queue.rs` | `696d83983cdf0ff23148abe962c760c20783c79a` |
| T224 `optimization/handoff.rs` | `58a0a39cfec5c245a643737bd8c2bdefd885cdb4` |

## Why ready work stopped

MCP persists a configured worker and its dependency IDs. T208 already checked the queue on a slot release or an explicit `done`. The status channel is volatile, some failed starts skipped it, and the heartbeat checked projects with coordinator seats for notes. It never revisited the global worker queue. In the baseline test at `bd27571`, dropping the status wake left two eligible workers queued through three full ticks. An explicit drain dispatched both.

Only Council's committed `done` satisfies a dependency. An ordinary turn ending, an interrupted session becoming idle, a failed start and a cloud receipt cannot do so. Failures and released slots prompt an immediate search for other eligible work. A coordinator can be busy or absent during admission.

## Host contracts

* **Admission** uses `init` and `enqueue` for new held assignments. The host FIFO selects existing worker threads by update time and row ID. Under the registry lock, `lookup` and `claim_candidate_in` revalidate one selection. An immediate SQLite transaction commits the claim and its exact `Entry::attempt()` with the expected worker generation. The host refreshes provider, owner, limit, routing, subscription and planner evidence. Only `Ok(true)` from `begin_launch_candidate` permits the existing dispatcher to send that attempt. Local and cloud registration and delivery guards still apply.
* **Identity** uses the assigned account as the queue owner. The SHA-256 input digest covers the authorized assignment and planner facts. An output commit, provider receipt or reconnect generation cannot replace it. The generation-guarded owner action and T222 `record_completion_in` commit together. Recovery rechecks older committed decisions against the original binding. Direct parents remain mandatory in `dispatch::planner_input` without creating synthetic jobs for them.
* **Recovery** uses `reconcile` to free a provably unsent reservation. A consumed send right with unknown delivery stays reserved for inspection. Startup and full heartbeats check up to 32 committed completions, 32 interrupted reservations and 32 FIFO candidates per pass, with up to eight dispatch attempts. Heartbeats continue past held pages.
* **Judgment** uses a per-project, per-owner sequence written with the worker status. After host identity checks, T224 `catch_up` calls `inspect` with each event. A 75 ms timer groups notifications per project. An eligible coordinator consumes up to `PAGE_SIZE` (32) records with one timeline note. `Cursor::acknowledge`, cursor advancement, journal removal and the note commit together. A busy seat or a rollback leaves unconsumed rows for idle or heartbeat. A lost channel send after consumption leaves the note visible and cannot generate another automatic turn.
* **Off switch** uses the existing `heartbeat_minutes = 0` setting. A disabled fresh store creates no optimization tables. Legacy startup and slot-release behavior remains available for unenrolled workers. Enrolled work stays held while disabled. These tables use idempotent initialization without a numbered schema migration.

## Read limits

Each T222 candidate check admits a context of up to 256 entries including the candidate, enrolled direct prerequisites and reservations across all projects. Overflow keeps the worker held. The host uses indexed lookups and targeted claim and launch operations. It does not call the whole-queue `entries`, `inspect`, `claim_next` or `begin_launch` during recovery.

New submissions still validate the entire changed project graph in `enqueue`. The existing planner and local capacity checks still read the thread inventory. Dependency expansion can traverse the whole prerequisite graph. The existing heartbeat enumerates projects and can read workers and their timeline items. SQL limits cap rows returned, while filtering and sorting may examine more rows. No fixed byte or elapsed-time bound follows from the page size.

## Offline check

Use an isolated copy on RAM or the designated test volume with the pinned offline dependencies and the frontend Mermaid asset available. The headless harness exercises the real MCP and supervisor paths with fixture transports. It excludes native desktop startup and live provider access.

```sh
python3 -B scripts/orchestration-offline.py
cargo test --offline --manifest-path src-tauri/target/core/Cargo.toml --lib -- \
  queue_recovery mcp_spawn_local_cap mcp_spawn_held_cloud held_cloud_queue_reopens \
  --nocapture --test-threads=1
```

The timing probes measure the interval from the post-commit `done` event or the start of the recovery tick to worker registration. They exclude waiting for the next heartbeat and provider response time. The two-project fixture checks FIFO order and counts duplicate registrations across three ticks.
