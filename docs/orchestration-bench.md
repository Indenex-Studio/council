# Council orchestration benchmark

Run from the repository root on Linux with Python 3.10+ and a system-wide monotonic clock.

```sh
cd scripts/orchestration-bench
python3 -B test_bench.py
python3 -B bench.py --repeats 3 | python3 -B bench.py --table
python3 -B bench.py --table < baseline.json
```

The default runs offline. It starts only local Python workers, uses no third-party packages and needs no project checkout inside a fixture. Repeats range from 1 to 5, default 3. To regenerate both tracked artifacts, run these commands in that directory.

```sh
time python3 -B bench.py --repeats 3 > baseline.json
time python3 -B bench.py --table < baseline.json > baseline.md
```

## Recorded evidence

[Raw observations](../scripts/orchestration-bench/baseline.json) and [full report](../scripts/orchestration-bench/baseline.md) were generated on the cloud worker with Python 3.12.14, based on Council v0.1.46 at 6e9e121. The batch took 2.591 s of wall time and rendering took 0.069 s. These medians measure the local harness including the serial reference solver.

| Phase | Verified | Startup ms | Dispatch ms | First useful ms | Verified ms |
|---|---:|---:|---:|---:|---:|
| Cold | 30/30 | 64.5185 | 0.019038 | 64.7062 | 64.7277 |
| Warm | 30/30 | 0 | 0.007117 | 0.036427 | 0.0473875 |

Three separate warm bug probes discarded the first candidate, discarded both candidates, or stopped after dispatch. One recovered in 0.154663 ms with two checks and one retry. One failed and one was abandoned. Neither received a verified time. OS scheduling and caches affect these measurements. No Council or provider latency, model ranking, usage or visual desktop quality can be inferred.

## Workload and interpretation

[fixtures.py](../scripts/orchestration-bench/fixtures.py) pins the objective, data, output keys, permissions and expected JSON per category. Each request gets a fresh decode, including on retry. SHA-256 covers the compact sorted request and expected JSON together. Send only the request to workers. Each expected field is one test, compared as canonical JSON with exact keys. Keep the checker outside the worker. Never execute candidate code.

| Category | Acceptance |
|---|---|
| bug | Page counts at zero, boundary and overflow |
| feature | Stable case-insensitive unique items |
| debug | First failed stage and cause |
| refactor | Shared prefix and ordered suffixes |
| architecture | Dependency layers with sorted peers |
| tests | Both adjacent rejected integers |
| review | Line swallowing the error and rethrow fix |
| graphical_implementation | Exact 3×3 raster |
| visual_verification | Changed pixel coordinates |
| parallel | Both independent sums integrated by key |

Cold includes a fresh interpreter and imports through receipt of the start timestamp. Warm reuses that interpreter immediately with a clean request and no launch cost. Each pair has a five-second subprocess timeout. The serial baseline also solves both parallel shards serially. Dispatch sums request decoding and byte accounting across attempts. First useful marks the first integrated candidate that subsequently passes. Verified time runs from launch through dispatch, work, JSON integration and final acceptance including any correction. Elapsed includes terminal bookkeeping even on failure. Context counts canonical request bytes on every dispatch. Reviews count checker invocations, defects count failed fields across attempts, and passed/tests describe the last check. There is no subsequent independent escape observation offline.

The table groups by configuration, phase and injection. Status columns are counts and other columns are medians across individual runs. A missing value anywhere in a group yields **unknown** for that metric. JSON uses null for missing observations. Compare only matching category sets, fingerprints, repeat counts, permissions and phases. Keep failed and abandoned rows in the denominator. Require full acceptance and no observed escapes before comparing speed. Inspect raw rows for per-category results. The baseline measures overhead on small data tasks. Production engineering, screenshot capture and actual concurrent scheduling require separate evidence.

## Opt-in Council adapter contract

There is no live launcher here. Plan generation and importing one local terminal event are separate explicit operations. For example, to inspect a plan and later read a sanitized event from standard input, use the following in the benchmark directory.

```sh
python3 -B bench.py --plan mixed_sonnet_sol parallel cold
python3 -B bench.py --import-council mixed_sonnet_sol parallel cold | python3 -B bench.py --table
```

Configuration names are experiment labels only. Single-worker plans are single_sonnet, single_sol, single_astra_medium, single_astra_high and single_opus. Use medium effort unless explicitly high. Two-worker plans are parallel_sonnet (two Sonnet workers), mixed_sonnet_sol (one each), astra_led and opus_led (high-effort lead plus medium Sonnet worker). Count the lead in the two slots. Automatic uses Council routing within one or two slots. Split independent keys where possible, otherwise use independent review. Record the actual role assignments locally. Leave unavailable configurations unknown.

The external Council operator must implement these controls **before** starting any work. Import validation alone cannot enforce a live budget.

1. Require explicit authorization for one plan, with a fresh isolated session and the exact request. Resolve every alias against provider-confirmed account support and IDs through signed-in standard-speed CLIs. Block unknowns, paid or extra usage, fast mode, Fable, old generations and unapproved substitutions. Preserve normal trust, review and permission gates. No API calls, credential inspection, nested agents or automatic approvals.
2. Allow only read_input and return_json. Give no tools, filesystem writes or network access to the task. Use a fresh process for cold or an already initialized idle process with clean task state for warm. Reserve one run, at most two worker slots, one retry total, 65,536 cumulative context bytes and 120,000 ms including startup, review and integration. Reject dispatch if headroom or included usage cannot be established. Stop all work at the deadline, on cancellation or before exceeding a cap. Never loop plans on one authorization.
3. From Council dispatch, worker, correction, review and integration events use a common monotonic origin. Capture startup to readiness, cumulative dispatch time, first accepted contribution and end through final verification. Count retries, reviews, human interventions, pre-acceptance defects and subsequent independent findings (escapes). Record only provider-reported per-run token totals and usage percentage, omitting incomplete totals. Never infer them from context size or account balance. Keep provider-confirmed IDs in a separate local audit record. Do not include prompts, credentials or raw logs in telemetry.
4. Feed one JSON object up to 128 KiB. Required fields are plan (exact plan object), permissions (exact request permission list), runs (1), workers (allocated slots), retries, context_bytes, elapsed_ms and status (verified, failed or abandoned). Include result as the integrated JSON object for acceptance. A verified run requires all fields to pass and an explicit escapes count of zero. Missing escape evidence fails the live gate. Report stopped runs even without a result. Reject invalid or over-budget telemetry and retain the incident separately for audit.
5. Optional numeric fields are startup_ms, coordination_ms, first_useful_ms, reviews, human_actions, defects, escapes, worker_ms, input_tokens, output_tokens and usage_pct (0–100). Sum active intervals per slot without double counting overlaps within a slot. Parallel efficiency is worker_ms divided by workers × elapsed_ms for multiple slots. This measures occupancy. It cannot establish speedup. Missing observations remain unknown.

## T191 integration

The integration lead can declare the bench module and call `bench::report(input: &serde_json::Value) -> serde_json::Value`. Pass the normalized array emitted by the runner/importer, or an object with that array in `runs`. Concatenate arrays for matched cohorts. This pure function returns status ok and rows for observed groups only, or invalid for missing input shape or group keys. It expects trusted normalized observations, with config, phase and injection as group keys. It rechecks test counts, escape evidence and verified time. It never starts workers or changes settings. The Python table additionally displays unobserved configurations as unknown.
