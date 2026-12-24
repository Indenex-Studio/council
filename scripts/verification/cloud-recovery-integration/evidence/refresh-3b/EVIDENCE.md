# Combined cloud recovery run, pin set `refresh-3b`: every step passed

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> The refresh-3 pins again, with one of T500's named cases under the name it has at this pin: dc45f9fa restored a_finished_claude_session_releases_its_slot_and_files. The refresh-3 run looked for the older name, found 2 of 3, and is kept as it was recorded.

> T498 had moved on when this set was run; refresh-4 holds its newer commit.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `f2c8ab2438c20d1824decb6c3193310529831cba` (**the branch on origin had moved on to `3b7077bfc2f8567e8cdad2147ea21de5148e8a2f`, which this run did not test**)
- T499: `6bd5e8c236109b66b561357369670c618b7ec2b2` (branch tip on origin matched)
- T500: `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6` (branch tip on origin matched)
- T501: `747ca186bfe77c8894a3fed560c9104d7148d52d` (branch tip on origin matched)
- Combined tree: `e70a6e99738afb7da1977ad4c73e2c0224447323` (merge commit `658501409c9f2d3a7d746cd91beeac53f97dd9fd`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `4e107aa2faf28076220748b03d89b76d0604f42e`; file hashes (sha256):
  - `run.py` `fbfb86a8c9c065c0e2373eecf08c477fbe66900b0ad0f83150f575e3496d684c`
  - `pins/refresh-3b.json` `b99ed086da35da581ed0b2249c5c38ecd769838f769e2048080d55ae0b006cf7`
  - `overlay/cloud_recovery_combined_tests.rs` `4b29c5a8e17d3dee30d92205b2c33bc2b34da635ad16cf94436f097b6fa3d3fe`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 15 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 | 1 s | git only |
| Combined tree | pass: tree e70a6e99738afb7da1977ad4c73e2c0224447323; each changed path equals its branch | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 6 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) | 77 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | pass: 8 tests passed, 0 failed, 0 ignored | 16 s | `cargo test --locked --lib -- t503_ --test-threads=1 --skip t503_loss_notice_is_written_once` |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored | 2 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ --skip t503_` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored | 5 s | `cargo test --locked --lib -- orchestration::dispatch:: projects::tests::cloud_autopilot_tests:: --skip t503_` |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved | 1 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::tests::cloud_autopilot_tests::a_finished_claude_session_releases_its_slot_and_files projects::tests::cloud_autopilot_tests::a_claude_session_is_silent_only_after_its_branch_was_read orchestration::dispatch::capacity_tests::an_unresolved_send_keeps_its_reservations_until_resolved` |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored | 17 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |
| Whole lib suite of the combined tree | pass: 933 tests passed, 0 failed, 13 ignored | 69 s | `cargo test --locked --lib -- --skip t503_` |

**Combined tests not run on this pin set** (T498 at this pin keeps no mark of its notice in the disconnect record, which this test reads. It applies from T498 41e120c on.): `t503_loss_notice_is_written_once*`. They are not passes.
