# Synthetic shadow comparison for Hearthwood #5813

Run from the Council root with Python 3.10+ and its standard library.

```sh
python3 -IB -m unittest discover -s scripts/verification/shadow-metrics -v
python3 -IB scripts/verification/shadow-metrics/shadow_metrics.py
```

The second command prints the built-in **synthetic** example. All inputs are
in-memory fixtures. There is no production format, importer, CI query or
status writer. Even a perfect comparison always lists `synthetic_only` among
the activation blockers. Existing checks and publication rules stay in force.

## What the comparison counts

Each fixture lists its PRs up front, with one category per PR. A unique alias
stands for one exact T225 target including scope, revisions, generation and
plan. Both sides use that alias. A new revision gets a new alias. Missing sides
remain visible, and repeated or unlisted target aliases are rejected.

Each target contributes one cell to the CI × shadow matrix overall and in its
category. A CI attempt represents the full required outcome. Any confirmed,
applicable failure wins over a later pass. Otherwise all attempts must be
explicit passes. Missing, skipped, cancelled and unrecognized results leave
CI unknown. T225's `Ci::Existing` only means CI is available.

| Shadow observation | CI pass | CI fail | CI unknown |
| --- | --- | --- | --- |
| `ShadowReady` | Confirmed prediction | False accept | Fallback |
| `RequireExistingCi` | Fallback | Fallback | Fallback |
| `Blocked` | Blocked | Blocked | Blocked |
| Missing or unknown | Fallback | Fallback | Fallback |

Fallback retains existing CI. `unknown_pairs` counts targets with either side
unknown once, overlapping the table. Any false accept adds a blocker for the
whole report, even after retries, a new revision or a merge. Unknown pairs
also add a blocker. These counts exercise no eligibility or recovery logic.

## Time and cost

Fixtures supply each distinct CI attempt once. Additional attempts on the
same target count as retries. Sum runner milliseconds across all attempts,
including failed and unmerged work. Divide by 60,000 and the number of distinct
merged PRs. Missing attempts, an incomplete runner meter, unknown merge status
or zero merges leave the ratio null. Local shadow overhead and CI wall latency
are independent per-PR readings and never enter the numerator.

Each timing reports known and missing PR counts. Totals need full coverage.
The midpoint median and nearest-rank p99 use known PR values only, including
unmerged PRs. Empty distributions return null. The p99 of a tiny fixture
describes its maximum and gives no estimate of production performance.

In the example both predictions for PR `a` precede the delayed failure for
`old`. Its passing retry leaves one false accept. The four targets include one
confirmed prediction, one fallback and one blocked target with unknown CI.
Five attempts cost 240,000 runner ms across two merges, or **2 runner-minutes
per merge**. Local overhead totals 150 ms with median 50 ms and p99 80 ms.

## Prior work checked on Council main `0e74c4c`

- [#35](../environment/README.md) inventories environments.
  [#36](../../../src-tauri/src/optimization/impact.rs) advises on full-check order.
  Neither supplies authoritative CI outcomes.
- [#37](../eligibility-review/README.md) includes T225 (`a9dba645`).
  [Eligibility](../../../src-tauri/src/optimization/eligibility.rs) owns decisions
  and disables predictions after an authenticated contradiction.
- T203 (`cc56d25d`) already covers [task compute, retries, median/p95 and check
  audits](../../../src-tauri/src/optimization/metrics.rs). Its branch also
  contains `scripts/verification/throughput` for task and worker measurement.
  Check durations and worker effort cannot establish runner or local costs.

Real pairing, failure provenance, complete attempt and merge histories and
independent meters would require host evidence outside these fixtures.
