# Combined cloud recovery run, pin set `refresh-2`: every step passed

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> Pins given by the coordinator after T501's fixes and a further T500 change. T498 and T499 are as in the refresh set.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `f2c8ab2438c20d1824decb6c3193310529831cba` (branch tip on origin matched)
- T499: `6bd5e8c236109b66b561357369670c618b7ec2b2` (branch tip on origin matched)
- T500: `0ca5f413c1ccfc073249564da2371ee3181cead2` (**the branch on origin had moved on to `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, which this run did not test**)
- T501: `747ca186bfe77c8894a3fed560c9104d7148d52d` (branch tip on origin matched)
- Combined tree: `409358f9340418a0ae4aadd77f64c8a44eb4bcc4` (merge commit `fe6fb486f242e6a393e74a46c2a69a569775c294`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `22fff99ebd802ddc349f66056581caa93e73e43b`; file hashes (sha256):
  - `run.py` `43a8aad3131126a4bc878ccfad67bc51f2ea26ff00ca2a4f789acb02b3a8d19c`
  - `pins/refresh-2.json` `749b41f972bcf22a924dea8cdb9549b0c2b01506a60efe5ef791d63ba61d38f6`
  - `overlay/cloud_recovery_combined_tests.rs` `8ab20f7cab370f06af1e55b90ac781ca6db941530e9868458545ef4b4091849b`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 15 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T500 | 2 s | git only |
| Combined tree | pass: tree 409358f9340418a0ae4aadd77f64c8a44eb4bcc4; each changed path equals its branch | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 7 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) | 81 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | pass: 8 tests passed, 0 failed, 0 ignored | 16 s | `cargo test --locked --lib -- t503_ --test-threads=1` |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored | 2 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ --skip t503_` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 25 tests passed, 0 failed, 0 ignored | 5 s | `cargo test --locked --lib -- orchestration::dispatch:: projects::tests::cloud_autopilot_tests:: --skip t503_` |
| T500's named cases, each by its exact name | pass: all 2 named tests ran and passed: a_finished_or_silent_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read | 1 s | `cargo test --locked --lib -- --exact projects::tests::cloud_autopilot_tests::a_finished_or_silent_claude_session_releases_its_slot_and_files projects::tests::cloud_autopilot_tests::a_claude_session_is_silent_only_after_its_branch_was_read` |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored | 18 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |
| Whole lib suite of the combined tree | pass: 931 tests passed, 0 failed, 13 ignored | 69 s | `cargo test --locked --lib -- --skip t503_` |
