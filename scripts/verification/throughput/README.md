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
