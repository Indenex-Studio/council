# Combined cloud recovery run, pin set `refresh-5b`: every step passed

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> The refresh-5 pins again after a correction to this harness's own notice test. In the refresh-5 run that test timed out in its last control, which removed the record's notice mark and waited for a second notice. T498 at c8274652 finds the existing notice by its reference and writes none, as its own tests require. The control now removes the notice and the mark together. The refresh-5 record is kept as it ran.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `c8274652b37af470a941b35ac238289b9e05a511` (**the branch on origin had moved on to `51bf21d6a0ee1471cd1011f4d7786f247ee5f4dc`, which this run did not test**)
- T499: `6bd5e8c236109b66b561357369670c618b7ec2b2` (branch tip on origin matched)
- T500: `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6` (branch tip on origin matched)
- T501: `747ca186bfe77c8894a3fed560c9104d7148d52d` (branch tip on origin matched)
- Combined tree: `8541ed912a8d0799d165f409307361551d637a48` (merge commit `7377d343fdb30a73fd56cfbcdcf7c37ba574788e`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `6293c6dbd6585daf2578e11d4d6f3e140ef21c9b`; file hashes (sha256):
  - `run.py` `5a5b1b27e2d7b3fc431495f388c924a6e4264e4f7478e0f3e609330602aa0590`
  - `pins/refresh-5b.json` `da7e5385535be776319ef604e9f35821116283a02e51346fa4583f6afe7a5f7d`
  - `overlay/cloud_recovery_combined_tests.rs` `ffdbb3844e730399f5fc5abf2eed6612c178e04fbfbbd6a88228fb7c5e8597b7`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 | 1 s | git only |
| Combined tree | pass: tree 8541ed912a8d0799d165f409307361551d637a48; each changed path equals its branch | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 6 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) | 75 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | pass: 9 tests passed, 0 failed, 0 ignored | 19 s | `cargo test --locked --lib -- t503_ --test-threads=1` |
| T498's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ projects::tests::cloud_launch_tests:: --skip t503_` |
| T498's named cases, each by its exact name | pass: all 7 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker | 2 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::worker::disconnect::tests::a_launch_without_a_task_id_stores_no_path_or_prompt_text projects::worker::disconnect::tests::an_echoed_prompt_never_decides_the_cause projects::worker::disconnect::tests::a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends projects::worker::disconnect::tests::failed_notice_writes_leave_exactly_one_notice_after_restart projects::worker::disconnect::tests::cause_survives_restart_and_busy_and_resets_only_on_a_new_turn projects::worker::disconnect::tests::one_notice_per_disconnect_episode_also_across_turns_and_restarts projects::tests::cloud_launch_tests::a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored | 5 s | `cargo test --locked --lib -- orchestration::dispatch:: projects::tests::cloud_autopilot_tests:: --skip t503_` |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved | 2 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::tests::cloud_autopilot_tests::a_finished_claude_session_releases_its_slot_and_files projects::tests::cloud_autopilot_tests::a_claude_session_is_silent_only_after_its_branch_was_read orchestration::dispatch::capacity_tests::an_unresolved_send_keeps_its_reservations_until_resolved` |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored | 17 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |
| Whole lib suite of the combined tree | pass: 939 tests passed, 0 failed, 13 ignored | 69 s | `cargo test --locked --lib -- --skip t503_` |
