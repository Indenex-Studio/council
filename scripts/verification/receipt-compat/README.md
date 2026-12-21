# T217 receipt to T202 evaluator compatibility

Test staging only. It checks whether a receipt produced by the pinned T217
`execution.rs` is consumed by the pinned T202 `evidence.rs`, and by the
`evidence.rs` in this checkout when that differs. It registers nothing, adds no
adapter and issues no approval or decision of its own.

**Status: not yet executed.** The five tests in `compat.rs` have been parsed
and formatted with rustfmt but never compiled. Their expected decisions were
derived by reading both pinned files. Treat them as predictions until
`run.py` exits 0. See `../results/t427.json`.

## Pins

| Source | Commit | File blob |
| --- | --- | --- |
| T217 `execution.rs` | 68ea733a8288dff61f5166d2d8608e62fffbfc65 | 74e73d42356cd464bb190dfd8cff42eea8a5c0f8 |
| T202 `evidence.rs` | 9860ec139f35c56f5e17843d5cb32c72f8b026c5 | 15d8a846b9d1e18b49fb9725537a6db79bf52f46 |
| main `evidence.rs` | dc4386a65a5c7c6593cad8f66108d96a8818a622 | 15d8a846b9d1e18b49fb9725537a6db79bf52f46 |

Main's evaluator is byte-identical to T202's. T217's file is not on main.

## Running

From the repository root on Linux with Python 3, Rust, Cargo, GNU printf, both
pinned commits in the local object database and the 21 crates of `Cargo.lock`
in the local Cargo cache. Versions and checksums come from the desktop lockfile.

```sh
python3 -I -B scripts/verification/receipt-compat/run.py
```

Exit 0 means every test passed. Exit 1 means a build or test failed. Exit 2
means a pin or tool was unavailable and nothing was verified. The script never
fetches or installs. It copies the pinned blobs into a private RAM directory
and removes it on exit.

## How the two sides are joined

T217's `Host` trait and `Pilot.host` are private, so only its in-file test
`Fixture` can produce a real receipt. `run.py` therefore adds one `mod`
declaration at the end of T217's own `tests` module in the staged copy. That is
the only change to either pinned source. `compat.rs` then drives the genuine
fixture, copies the borrowed `Evidence` inside `Pending::handoff`, and passes
the original result bytes to `evidence::evaluate`.

| Test | Boundary |
| --- | --- |
| `genuine_pass_and_failure_receipts_reach_exact_t202_decisions` | Delivered pass and failure, withheld artifact bytes, edited result |
| `refused_or_undelivered_receipts_stay_missing` | Each T217 refusal, and result bytes whose handoff was refused |
| `superseded_retry_receipts_cannot_stand_in_for_the_latest_run` | Old receipt after a retry, duplicates, approval carry-over, validity edges |
| `receipts_bind_one_scope_candidate_plan_encoding_and_generation` | Other scope, other candidate, re-encoded plan, moved head |
| `prerequisite_keys_round_trip_between_t202_components_and_t217_grants` | A T202 component key used as a T217 grant dependency |

## Findings from reading the pinned sources

* The wire result and the four `Attestation` fields line up. No schema change
  is needed for the two files to interoperate.
* No production caller joins them. On main nothing constructs a T217 `Host`,
  and the handoff closure that would build `Trust.runs` does not exist.
* T202's `Attestation` has no head generation or plan binding. Only the
  aggregate covers them. A caller must compare `Evidence.head_generation`,
  `Evidence.plan_binding`, project, trust domain and check ID itself before
  installing an attestation. The tests assert only that an approval does not
  transfer across a moved head or a re-encoded plan.

## Not covered

* Main's `assessment.rs` wrapper, which needs the whole desktop crate.
* T217's Python `runner-measurements` bridge, whose tests use a simulated receipt.
* Any live host, transport, signing, durable replay ledger or real toolchain.
