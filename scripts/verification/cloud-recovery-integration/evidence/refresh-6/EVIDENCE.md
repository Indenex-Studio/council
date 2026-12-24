# Combined cloud recovery run, pin set `refresh-6`: every step passed

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> Pins given by the coordinator after T498's commit 87195ff9: only the structure of a diagnostic is trusted, and a task ID learned late in the same turn is bound to the record. T499, T500 and T501 are as in refresh-5b.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `87195ff9d2f0e8871f4ee07f64d6599c3bb69a76` (**the branch on origin had moved on to `a376899a589236cb43b3960bc23a59638164b5c5`, which this run did not test**)
- T499: `6bd5e8c236109b66b561357369670c618b7ec2b2` (branch tip on origin matched)
- T500: `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6` (branch tip on origin matched)
- T501: `747ca186bfe77c8894a3fed560c9104d7148d52d` (branch tip on origin matched)
- Combined tree: `90fed09c64808db6417e0aed6da3432cc9405fe2` (merge commit `e13681e686573d625d9c604b98cc5a4011ea93ba`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `1a7266e56850253719a90c73bb62774b466f5150`; file hashes (sha256):
  - `run.py` `4870d5ef0e658657187e5ff812fc5f2573d35350a44b8155d3f1d2e8473530a0`
  - `pins/refresh-6.json` `9c7694ee03826e48ae7770e5d66bde64d2708f94cfa379ec2cfc84d5132d328a`
  - `overlay/cloud_recovery_combined_tests.rs` `ffdbb3844e730399f5fc5abf2eed6612c178e04fbfbbd6a88228fb7c5e8597b7`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 | 2 s | git only |
| Combined tree | pass: tree 90fed09c64808db6417e0aed6da3432cc9405fe2; each changed path equals its branch | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 6 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) | 67 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | pass: 9 tests passed, 0 failed, 0 ignored | 18 s | `cargo test --locked --lib -- t503_ --test-threads=1` |
| T498's own tests in the combined tree | pass: 22 tests passed, 0 failed, 0 ignored | 4 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ projects::tests::cloud_launch_tests:: --skip t503_` |
| T498's named cases, each by its exact name | pass: all 9 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins | 2 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::worker::disconnect::tests::a_launch_without_a_task_id_stores_no_path_or_prompt_text projects::worker::disconnect::tests::an_echoed_prompt_never_decides_the_cause projects::worker::disconnect::tests::a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends projects::worker::disconnect::tests::failed_notice_writes_leave_exactly_one_notice_after_restart projects::worker::disconnect::tests::cause_survives_restart_and_busy_and_resets_only_on_a_new_turn projects::worker::disconnect::tests::one_notice_per_disconnect_episode_also_across_turns_and_restarts projects::tests::cloud_launch_tests::a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker projects::worker::disconnect::tests::a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit projects::worker::disconnect::tests::a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored | 5 s | `cargo test --locked --lib -- orchestration::dispatch:: projects::tests::cloud_autopilot_tests:: --skip t503_` |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved | 1 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::tests::cloud_autopilot_tests::a_finished_claude_session_releases_its_slot_and_files projects::tests::cloud_autopilot_tests::a_claude_session_is_silent_only_after_its_branch_was_read orchestration::dispatch::capacity_tests::an_unresolved_send_keeps_its_reservations_until_resolved` |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored | 16 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |
| Whole lib suite of the combined tree | pass: 942 tests passed, 0 failed, 13 ignored | 63 s | `cargo test --locked --lib -- --skip t503_` |

Combined regression tests (this harness): the test output names these as run and passed:
- `t503_each_lost_reviewer_is_reported_exactly_once`
- `t503_failed_local_monitor_with_unknown_outcome_is_not_replaced`
- `t503_interrupted_turn_keeps_cause_receipt_and_reservation_across_restarts`
- `t503_loss_notice_is_written_once_across_recovery_restarts`
- `t503_lost_reviewer_is_reported_once_then_its_same_turn_pass_counts`
- `t503_report_cut_off_at_the_claim_or_note_is_made_once_by_the_next_start`
- `t503_restart_does_not_repeat_the_report_and_a_new_head_is_reviewed_on_its_own`
- `t503_same_turn_completion_after_a_lost_stream_releases_the_slot`
- `t503_stale_verdict_after_a_head_change_gets_no_reminder`

T498's named cases, each by its exact name: the test output names these as run and passed:
- `a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker`
- `a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends`
- `a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit`
- `a_launch_without_a_task_id_stores_no_path_or_prompt_text`
- `a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins`
- `an_echoed_prompt_never_decides_the_cause`
- `cause_survives_restart_and_busy_and_resets_only_on_a_new_turn`
- `failed_notice_writes_leave_exactly_one_notice_after_restart`
- `one_notice_per_disconnect_episode_also_across_turns_and_restarts`

T500's named cases, each by its exact name: the test output names these as run and passed:
- `an_unresolved_send_keeps_its_reservations_until_resolved`
- `a_claude_session_is_silent_only_after_its_branch_was_read`
- `a_finished_claude_session_releases_its_slot_and_files`
