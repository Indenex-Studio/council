# Worker completion and queue recovery

T226 continues T208 at `c81fa71ebee4474e4825c4aab193451416acbbfe`. The two module files come unchanged from the owners' published branches.

| Module | Pinned commit |
| --- | --- |
| T222 `optimization/work_queue.rs` | `696d83983cdf0ff23148abe962c760c20783c79a` |
| T224 `optimization/handoff.rs` | `242a0ddf38694bd2a9c68400a8a1ec33345ffa1c` |

## Why ready work stopped

MCP persists a configured worker and its dependency IDs. T208 already checked the queue on a slot release or an explicit `done`. The status channel is volatile, some failed starts skipped it, and the heartbeat checked projects with coordinator seats for notes. It never revisited the global worker queue. In the baseline test at `bd27571`, dropping the status wake left two eligible workers queued through three full ticks. An explicit drain dispatched both.

Only Council's committed `done` satisfies a dependency. An ordinary turn ending, an interrupted session becoming idle, a failed start and a cloud receipt cannot do so. Failures and released slots prompt an immediate search for other eligible work. A coordinator can be busy or absent during admission.

## Host contracts

* **Admission** uses `init` and `enqueue` for new held assignments. The host FIFO selects existing worker threads by update time and row ID. Under the registry lock, `lookup` and `claim_candidate_in` reserve a single candidate and save the original attempt with the expected worker generation in one transaction. `begin_launch_candidate` rechecks the live provider, owner, limits, routing, subscription and planner before consuming the send right. Native registration checks still apply. Legacy rows retain their existing generation and cloud delivery guards.
* **Identity** uses the assigned account as the queue owner. The SHA-256 input digest covers the authorized assignment and planner facts. An output commit, provider receipt or reconnect generation cannot replace it. `record_completion_in` runs with the generation-guarded owner action. `record_completion` can recover that action from the store. Direct parents remain mandatory in `dispatch::planner_input` without creating synthetic jobs for them.
* **Recovery** uses `reconcile` to free a provably unsent reservation. A consumed send right with unknown delivery stays reserved for inspection. Startup and full heartbeats check up to 32 interrupted reservations and 32 FIFO candidates per pass, with up to eight dispatch attempts. Heartbeats continue past held pages. T222 bounds keyed candidate context to 256 entries. These are limits on selected rows, not elapsed time or the work of the existing live planner.
* **Judgment** uses a per-project, per-owner sequence written with the worker status. T224 `inspect` checks the saved turn, attempt and worker identity against current state. A 75 ms timer groups notifications per project. An eligible coordinator consumes up to `PAGE_SIZE` (32) records with one timeline note in the same SQLite transaction. A busy seat retains pending records for idle or heartbeat. A lost channel send after consumption leaves the note visible and cannot generate another automatic turn.
* **Off switch** uses the existing `heartbeat_minutes = 0` setting. A disabled fresh store creates no optimization tables. Legacy startup and slot-release behavior remains available for unenrolled workers. Enrolled work stays held while disabled. These tables use idempotent initialization without a numbered schema migration.

## Offline check

Use an isolated copy on RAM or the designated test volume with the pinned offline dependencies and the frontend Mermaid asset available. The headless harness exercises the real MCP and supervisor paths with fixture transports. It excludes native desktop startup and live provider access.

```sh
python3 -B scripts/orchestration-offline.py
cargo test --offline --manifest-path src-tauri/target/core/Cargo.toml --lib -- \
  queue_recovery optimization::work_queue optimization::handoff \
  mcp_spawn_ projects::status::tests projects::heartbeat::tests \
  store::projects::tests:: store::schema::tests:: \
  projects::tests::dispatch_tests:: orchestration::planner::tests:: \
  --nocapture --test-threads=1
```

The timing probes measure the interval from the post-commit `done` event or the start of the recovery tick to worker registration. They exclude waiting for the next heartbeat and provider response time. The two-project fixture checks FIFO order and counts duplicate registrations across three ticks.
