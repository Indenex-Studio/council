# Combined cloud recovery run, pin set `refresh-5`: NOT PASSED

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> Pins given by the coordinator after T498 fixed four review findings (c8274652): the cause of a launch without a task ID, an echoed prompt, the time of a cause, and notices whose write failed. T498 now also changes one assertion in the existing projects/tests/cloud_launch_tests.rs. T499, T500 and T501 are as in refresh-4.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `c8274652b37af470a941b35ac238289b9e05a511` (branch tip on origin matched)
- T499: `6bd5e8c236109b66b561357369670c618b7ec2b2` (branch tip on origin matched)
- T500: `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6` (branch tip on origin matched)
- T501: `747ca186bfe77c8894a3fed560c9104d7148d52d` (branch tip on origin matched)
- Combined tree: `8541ed912a8d0799d165f409307361551d637a48` (merge commit `7377d343fdb30a73fd56cfbcdcf7c37ba574788e`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `f105cbebe9ac376309b946a5ec55085a06b20d22`; file hashes (sha256):
  - `run.py` `f49370c35a8ac335817cd77206bb27f005981b33f587a17674e34263129747a9`
  - `pins/refresh-5.json` `90b7d8a8aeec6298d7ef4206eadb04298b4b463b35d0c5863577ae6ca1ccd7a8`
  - `overlay/cloud_recovery_combined_tests.rs` `4b29c5a8e17d3dee30d92205b2c33bc2b34da635ad16cf94436f097b6fa3d3fe`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; each branch on origin is at its pin | 1 s | git only |
| Combined tree | pass: tree 8541ed912a8d0799d165f409307361551d637a48; each changed path equals its branch | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 6 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) | 72 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | **FAIL**: exit code 101; 8 passed, 1 failed, 0 ignored. Failing: projects::autopilot_failure_tests::cloud_recovery_combined_tests::t503_loss_notice_is_written_once_across_recovery_restarts | 78 s | `cargo test --locked --lib -- t503_ --test-threads=1` |
| T498's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ projects::tests::cloud_launch_tests:: --skip t503_` |
| T498's named cases, each by its exact name | pass: all 7 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker | 2 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::worker::disconnect::tests::a_launch_without_a_task_id_stores_no_path_or_prompt_text projects::worker::disconnect::tests::an_echoed_prompt_never_decides_the_cause projects::worker::disconnect::tests::a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends projects::worker::disconnect::tests::failed_notice_writes_leave_exactly_one_notice_after_restart projects::worker::disconnect::tests::cause_survives_restart_and_busy_and_resets_only_on_a_new_turn projects::worker::disconnect::tests::one_notice_per_disconnect_episode_also_across_turns_and_restarts projects::tests::cloud_launch_tests::a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored | 5 s | `cargo test --locked --lib -- orchestration::dispatch:: projects::tests::cloud_autopilot_tests:: --skip t503_` |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved | 1 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::tests::cloud_autopilot_tests::a_finished_claude_session_releases_its_slot_and_files projects::tests::cloud_autopilot_tests::a_claude_session_is_silent_only_after_its_branch_was_read orchestration::dispatch::capacity_tests::an_unresolved_send_keeps_its_reservations_until_resolved` |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored | 17 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |
| Whole lib suite of the combined tree | pass: 939 tests passed, 0 failed, 13 ignored | 69 s | `cargo test --locked --lib -- --skip t503_` |

Failing tests:
- Combined regression tests (this harness): `projects::autopilot_failure_tests::cloud_recovery_combined_tests::t503_loss_notice_is_written_once_across_recovery_restarts`
