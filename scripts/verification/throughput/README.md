# Offline outcome accounting

From this directory run `python3 -B account.py < batch.json`. It reads one JSON
object from stdin and writes one JSON report to stdout. Run the in-memory tests
with `timeout 10s python3 -B test_account.py -v`. Only Python's standard library
is used. No provider calls, task execution, clock sampling or persistence.

## Input

Use the T203 task batch in `src-tauri/src/optimization/metrics.rs` at
`2031e3a13fc6bdb95cb13cd02ef39ca6876102c3` (blob
`3ce421d0f549157e1ade27686ccace5b7599e289`). Supply validated task rows,
both positive wall windows in milliseconds and these additional fields.
The T199 check-only envelope lacks task outcomes and is unsupported.

- Set top-level `kind` to the same evidence kind as every row. This also
  identifies empty observations. Use `simulated` for artificial fixtures.
- Declare `expected_ids` before observation, one stable ID per intended task
  on both sides. Do not assign a new ID to a retry or correction.
- Each row is the single cumulative snapshot for its side and ID at cutoff.
  `worker_ms` is optional, with one measured worker-time total per
  `attempt_ms` entry, including any parallel worker effort. Do not use
  verification compute, latency or concurrency to estimate worker time.
- Set `censored: true` with `outcome: "unknown"` only for a task known to be
  unfinished at cutoff. Include work incurred to cutoff. Unknown without
  censoring means unresolved status. Missing means no row for a roster ID.
- Capture `corrections` as distinct correction rounds through first acceptance
  or through failure/cutoff. Preserve that count on merge. Accepted includes
  merged. A retry is an additional attempt, independent of corrections.
  Use `model_confirmed: true` only for a confirmed provider/model throughout
  the task. Leave it false for mixed or unconfirmed attribution.

The additions are extra JSON fields that the pinned task parser ignores.
The script also accepts empty rows to audit an entirely missing roster.
The CLI caps input at 1 MiB, 256 expected tasks, 512 rows and 32 attempts
per row. It checks accounting invariants and relies on upstream validation
for the rest of the T203 schema. See `fixture()` in the tests for a full batch.

## Interpretation

`recorded` describes all supplied rows on a side, including unattributed
work. `cohorts` partitions the attributable subset by project, workload,
task class, subscription, confirmed provider/model and concurrency. Never add
these subtotals to `recorded`. Missing tasks cannot be attributed. Rates count
recorded acceptances per full side window, including time spent waiting.
Partial rates are descriptive only. Worker milliseconds can exceed elapsed
milliseconds. Worker cost per acceptance includes failed and unfinished work.
Unknown worker totals and unavailable correction counts remain null.

`measured_comparison` contains paired summaries only for a complete observed
roster with matching dimensions and nonempty identical requirement sets,
known terminal outcomes, worker times and correction counts. Cross-model mode
is excluded. Input provenance and roster completeness are caller assertions.
Even the observed-mode unit tests use constructed data. The tool makes no
winner, trust, adoption or savings decision. T203 owns regression checks.

## Importing sanitized Council evidence

Use `python3 -B importer.py < sample.json` or call `importer.import_runs(data)`.
Run the focused tests with `timeout 10s python3 -B test_importer.py -v`.
The importer reads only stdin. Supply redacted, independently validated exports.
Exclude account details, requests, results, logs, usage and personal data.
The code neither launches benchmarks nor authenticates evidence.

The source pin is Studio `a9df37bc431aa19351099d81f505859add44f72c`.
`sample.json` contains rows 0 and 60–62 (zero-based) from
`scripts/orchestration-bench/baseline.json`, blob
`2ae268c42e0f53a608d4ecf111db9311a28b1785`. The importer accepts the normalized
array or `{"runs":[...]}` used by `src-tauri/src/orchestration/bench.rs`.
It also accepts one redacted terminal event with a nested `plan`, or such
events in `runs`. Keep only the plan's config, category, fixture and phase,
plus terminal status, elapsed_ms, workers, worker_ms, retries and optional
repeat/run_id. A raw event lacks an independent checker verdict. Never use
a table of medians, activity feed or CLI transcript as input.

### What survives import

- Each fact is keyed by config, category, fixture fingerprint, phase,
  injection and optional repeat/run_id. Duplicate keyed observations count
  once. Conflicting facts and ambiguous anonymous repeats fail closed.
  Array position is never a task or attempt ID.
- Attempts count dispatches (one plus explicit retries), including abandonment.
  Acceptance requires normalized verified status, positive complete tests,
  verified time and zero escapes. Only the offline baseline permits null
  escapes. Acceptance is benchmark-specific and says nothing about a merge.
  Abandonment or incomplete verification leaves the outcome unknown.
- `facts` preserves fractional milliseconds. Run-level `reported_worker_ms`
  remains separate. Neither elapsed time, verified time, retries, event gaps,
  tokens nor slot capacity establish per-attempt worker time.
- Baseline and fault injections are always simulated. Unclassified inputs
  remain unclassified. No model confirmation comes from a config label,
  requested model, synthetic run or monitor generation number.

### Optional independent join

The host lacks a paired predeclared task roster, stable run-to-attempt and
attempt-to-agent history, correction identities through acceptance, worker
meter coverage, verification compute by attempt, side windows, subscription
evidence and an explicit censoring signal. The current `orchestration_runs`
snapshot can replace older generations. Preserve independent evidence at
collection time. Leave absent values unknown. Without it, the importer still
returns facts and leaves `accounting` null.

To join, extend the runs object with `kind`, `project`, `subscription`,
`baseline_window_ms`, `candidate_window_ms`, `agents` and `roster`.
Each roster entry has `id`, `side`, `run` (the complete key above, including
repeat or a unique export run_id) and optional `meters`. Declare both sides
before observation. Missing runs appear with `missing: true`. Each meter
is a final reading for a zero-based attempt, for example

```json
{"attempt":0,"verification_ms":5,"correction_ids":["r1"],
 "busy_intervals":[{"slot":0,"start_ms":10,"end_ms":40}],
 "agents":[{"thread_id":"t","generation":2}]}
```

Use only independent worker busy-meter intervals, half-open integer
milliseconds relative to launch. Report all slots through cutoff. An empty
list asserts measured zero. Omit the field for unmeasured work. Within each
slot the union is charged once in attempt order, including overlapping
corrections. Distinct slots add. The total must agree with any reported
worker_ms. Count distinct explicit correction IDs through first acceptance
or termination across all attempts. Do not derive them from review counts.

Top-level agents are the redacted `thread_id`, `generation`, `provider` and
`confirmed_model` fields of Council's agents snapshot. Link every participating
generation explicitly per attempt. Restarts never increment retries. Each
attempt needs the allocated number of distinct threads and a single common
confirmed identity across every link. Stale or missing links cannot fill
another generation. Caller-provided provenance, complete links and meter
coverage cannot be independently authenticated by this offline tool.

Only complete observed pairs proceed to `account.account` with the integrated
benchmark checker as the requirement. The adapter rounds latency to integer
milliseconds there. The original facts retain precision. Fixture, phase,
category and repeat must match before the accounting cohort checks.
See `example()` in the importer tests for the complete constructed protocol.
No actual usage is represented. The CLI caps input at 1 MiB, 1,024 terminal
records and agent snapshots each, 512 unique runs, 256 paired IDs, two
attempts and 64 meter intervals per attempt.

## T226 transition timings

From this directory run `python3 -B journal.py < redacted.json` or call
`journal.report(batch)`. Run `timeout 10s python3 -B test_journal.py -v` for
the in-memory fixtures. The source pin is Studio Council
`4a28bde38bdede390808875a9717a19c0de8e65f`. The fixtures exercise state
transitions only. They provide no measured Council performance evidence.

### Source and missing evidence

At this pin, `optimization_notice` records identity and sequence, without
event time. Consumption deletes covered rows. The review source and registered
receipt establish causality but lack interval endpoints. A database snapshot
alone cannot reconstruct these durations. This reader accepts a redacted
projection of committed transitions with independent source timestamps.
It does not open a store or add instrumentation. A host integration must
capture original timestamps before deletion, preserving them across replay.

Use the T203 `kind`, `expected_ids` and `rows` envelope, one row per task and
side. See `test_journal.fixture()` for the complete shape. Timings can be
read independently of worker compute, aggregate windows and acceptance.
Each row carries the existing matching dimensions, outcome and requirements,
plus these fields.

- `dispatch` contains the implementation's opaque `owner`, worker `id`,
  `revision`, queue `attempt`, worker `generation` and `queue_seq` saved at
  admission. These are distinct identities. Use one selected dispatch per
  task and side. Do not combine retries or generations into a single duration.
- `target` selects a specific output `head`, review source `version` and
  registered reviewer thread `receipt`. Preserve the target across reviewer
  events. Never export the launch token. Multiple reviewers require an
  explicitly selected receipt common in role to both sides.
- `transitions` contains committed facts. Each has `event`, `committed: true`,
  `project`, `owner`, `worker`, `revision`, `attempt`, `generation`, `epoch`
  and `at_ms`. Use monotonic milliseconds and a stable identifier for the
  clock domain. Mark a new epoch on clock discontinuity. The identity on
  review events is the implementation source, not the reviewer dispatch.

| Metric | Start and end facts |
| --- | --- |
| queue_delay_ms | `queued` at T222 enqueue or requeue joined by FIFO `queue_seq` instead of the later attempt and generation, through the first committed `running` transition in admission::observe. Reservation or recovery poll time cannot substitute. |
| worker_idle_ms | Union of explicit current `notice` idle starts from notices::capture with nonempty turn and matching `resumed` events carrying `idle_seq`. |
| implementation_to_review_ms | `implemented` at completion::apply and review_host::completed_in with applied output head and version, through `registered` at review_host::registered_in for that head, version and receipt. |
| review_to_acceptance_ms | Authenticated registration through the independent `accepted` event with `verified: true` for the same target and an accepted or merged task. |
| verdict_to_acceptance_ms | Committed `reviewed` verdict from record_review with `passed: true` through that acceptance. |
| queue_to_acceptance_ms | Direct subtraction of queue entry from verified acceptance, including intermediate work and waits. |

An idle notice must carry `status: "idle"`, `current: 1`, `turn` and the
original owner-scoped `seq`. Supply `idle_seqs` as an independent complete list
of eligible starts for the selected worker generation. An explicit empty
list certifies zero. Missing coverage, an open interval or a missing notice
leaves idle unknown. Other workers and Git findings may share the owner's
sequence space, so numeric adjacency cannot establish coverage.

Only source facts count. Lost wakes do not erase facts. Replayed records
collapse and conflicting timestamps fail closed. Delivery, acknowledgment,
Git retry, heartbeat and restart signals supply no timings. A missing,
backwards or cross-epoch endpoint pair yields null. Each unrelated interval
retains its own coverage. An implementation marked done cannot by itself
establish subsequent independent acceptance.

The report keeps per-task timings and side-specific known counts. Each median
and nearest-rank p95 uses only dimension-matched pairs with both endpoints
known on both sides for that metric. `comparable_pairs` belongs to the labeled
evidence kind. Only observed inputs contribute to `observed_pairs`. No
speedup decision is made. Limits are 1 MiB on stdin, 256 task IDs, 512 rows,
256 transitions per row and 64 idle starts per dispatch.
