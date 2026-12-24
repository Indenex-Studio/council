# Combined cloud recovery run, pin set `original-late-verdict`: NOT PASSED

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> The originally assigned pins and tree once more, this time with the late-verdict test t503_stale_verdict_after_a_head_change_gets_no_reminder left in. The set `original` leaves that test out because it describes a fix T501 made after these pins. Here it runs against the original code, and its result is recorded as it is.

> The other tests left out of `original` stay left out. The whole lib suite is in the `original` record and was not run again for this set.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `d012d33f712cb0df0b92984cb7ac743c065e7938` (**the branch on origin had moved on to `e6ff751a84850bd9dc9a2679811a5b60fe115307`, which this run did not test**)
- T499: `77d268a55a93016e822158dd422b598a63a84069` (**the branch on origin had moved on to `6bd5e8c236109b66b561357369670c618b7ec2b2`, which this run did not test**)
- T500: `f72bae3ff8843afa5b8e6c332872df98ba86b22c` (**the branch on origin had moved on to `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, which this run did not test**)
- T501: `e77f0b279dcf63c98d0c57780ff6d77e698c1180` (**the branch on origin had moved on to `747ca186bfe77c8894a3fed560c9104d7148d52d`, which this run did not test**)
- Combined tree: `eec25cf4e7cfcb2f795c3f8d3655e61e6b485f06` (merge commit `7d418cb821b56f7592000e8da319a7a10c61b583`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `49daf4730fdb5f9c418952db2d6571c150d8abf2`; file hashes (sha256):
  - `run.py` `13b888d2c7b3e34fac499eaf23242b68d588018eb2ca4ff4e9305f9302e58733`
  - `pins/original-late-verdict.json` `3badba4ea0d52a79276f85b6773bc75f896ea426e6d7beb5d059b9abe03a42ae`
  - `overlay/cloud_recovery_combined_tests.rs` `ffdbb3844e730399f5fc5abf2eed6612c178e04fbfbbd6a88228fb7c5e8597b7`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 14 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498, T499, T500, T501 | 1 s | git only |
| Combined tree | pass: tree eec25cf4e7cfcb2f795c3f8d3655e61e6b485f06; each changed path equals its branch | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 6 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) | 76 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | **FAIL**: exit code 101; 5 passed, 1 failed, 0 ignored. Failing: projects::autopilot_failure_tests::cloud_recovery_combined_tests::t503_stale_verdict_after_a_head_change_gets_no_reminder | 69 s | `cargo test --locked --lib -- t503_ --test-threads=1 --skip t503_report_cut_off --skip t503_failed_local_monitor --skip t503_loss_notice_is_written_once` |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored | 2 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ --skip t503_` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 9 tests passed, 0 failed, 0 ignored | 1 s | `cargo test --locked --lib -- orchestration::dispatch:: --skip t503_` |
| T501's own tests in the combined tree | pass: 37 tests passed, 0 failed, 0 ignored | 15 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |

**Combined tests not run on this pin set** (the cut-off report and the failed local monitor describe T501's later fixes, and the notice test needs T498's notice mark from 41e120c on. The late verdict is not left out in this set.): `t503_report_cut_off*`, `t503_failed_local_monitor*`, `t503_loss_notice_is_written_once*`. They are not passes.

The whole lib suite was not run in this run (`--full`).

Combined regression tests (this harness): the test output names these as run and passed:
- `t503_each_lost_reviewer_is_reported_exactly_once`
- `t503_interrupted_turn_keeps_cause_receipt_and_reservation_across_restarts`
- `t503_lost_reviewer_is_reported_once_then_its_same_turn_pass_counts`
- `t503_restart_does_not_repeat_the_report_and_a_new_head_is_reviewed_on_its_own`
- `t503_same_turn_completion_after_a_lost_stream_releases_the_slot`

Failing tests:
- Combined regression tests (this harness): `projects::autopilot_failure_tests::cloud_recovery_combined_tests::t503_stale_verdict_after_a_head_change_gets_no_reminder`
