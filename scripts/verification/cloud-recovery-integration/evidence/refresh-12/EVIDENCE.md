# Combined cloud recovery run, pin set `refresh-12`: every step passed

Written by `run.py`. Do not edit by hand. It holds commit IDs, commands, counts and test names only.
It reports what this harness ran. It is not a review verdict on any branch.

> Pins given by the coordinator after T498's commit f01d403d: an echo cut inside a word decides neither limit nor cause, and an exit, closed output and a stated loss are each dated when seen. T499, T500 and T501 are as in refresh-11.

- Base: `c45a010dda2375b9f3190a3978b3146677b08b1e`
- T498: `f01d403d709e26337a80de3aae80807506e358fb` (branch tip on origin matched)
- T499: `6bd5e8c236109b66b561357369670c618b7ec2b2` (branch tip on origin matched)
- T500: `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6` (branch tip on origin matched)
- T501: `747ca186bfe77c8894a3fed560c9104d7148d52d` (branch tip on origin matched)
- Combined tree: `a0ac662eab38d435b6d9346b63de79e9e58d7acd` (merge commit `2f116b8b3542adfd91716c07f4c309c346d0e6f5`, fixed identity and date)
- Overlay on that tree: `?? src-tauri/src/projects/cloud_recovery_combined_tests.rs`, `?? src-tauri/tests/fakes/fake_codex_cloud_recovery.sh`, `M src-tauri/src/projects/autopilot_failure_tests.rs`
- Harness commit `164c7f5ed888e717f4f93353ecd7c62bab62efa4`; file hashes (sha256):
  - `run.py` `82de7ece1394a37abaa1d04bb049e343331e30537c6e30fb876431ce975a4727`
  - `pins/refresh-12.json` `4ffa9a68d6c89b662562bba1285afc6126e36172c6d52fbf26a7159bcd626e4e`
  - `overlay/cloud_recovery_combined_tests.rs` `ffdbb3844e730399f5fc5abf2eed6612c178e04fbfbbd6a88228fb7c5e8597b7`
  - `overlay/fake_codex_cloud_recovery.sh` `4879a96128b4e778abd27d7206dc63136540e851607baba9c734400a2648a596`
- Tools: git: git version 2.43.0, cargo: cargo 1.97.0 (c980f4866 2026-06-30), rustc: rustc 1.97.0 (2d8144b78 2026-07-07), python3: Python 3.13.18, sh: present, node: v22.24.0, npm: 10.9.9, npx: 10.9.9
- Missing tools: none
- Cargo target folder: reused from an earlier build in this container, so compile times are not from scratch

| Step | Result | Time | Commands |
|---|---|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9, 10.9.9 | 0 s | git only |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; each branch on origin is at its pin | 2 s | git only |
| Combined tree | pass: tree a0ac662eab38d435b6d9346b63de79e9e58d7acd; each changed path equals its branch; 27 named variants found in the source of their tests | 1 s | git only |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed | 0 s | git only |
| Front end for embedding | pass: front end built for embedding | 7 s | `npm ci`<br>`npx vite build` |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) | 92 s | `cargo test --locked --no-run` |
| Combined regression tests (this harness) | pass: 9 tests passed, each with its own passing line in the test output; 0 failed, 0 ignored | 18 s | `cargo test --locked --lib -- t503_ --test-threads=1` |
| T498's own tests in the combined tree | pass: 28 tests passed, 0 failed, 0 ignored | 47 s | `cargo test --locked --lib -- projects::worker::disconnect:: store::projects::tests::cloud_ projects::tests::cloud_launch_tests:: --skip t503_` |
| T498's named cases, each by its exact name | pass: each of the 16 named tests has its own passing line in the test output: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins, quoted_values_decide_neither_cause_nor_limit, private_text_in_a_multiline_value_never_changes_cause_or_limit, only_recognized_statements_at_the_start_of_a_line_are_read, a_prompt_that_mentions_streams_keeps_a_real_stream_loss_and_an_echo_stays_generic, a_limit_is_claimed_only_for_a_verified_capacity_diagnostic, an_echo_cut_inside_a_word_decides_neither_limit_nor_cause, exit_closed_output_and_a_stated_loss_are_each_dated_when_seen | 45 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::worker::disconnect::tests::a_launch_without_a_task_id_stores_no_path_or_prompt_text projects::worker::disconnect::tests::an_echoed_prompt_never_decides_the_cause projects::worker::disconnect::tests::a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends projects::worker::disconnect::tests::failed_notice_writes_leave_exactly_one_notice_after_restart projects::worker::disconnect::tests::cause_survives_restart_and_busy_and_resets_only_on_a_new_turn projects::worker::disconnect::tests::one_notice_per_disconnect_episode_also_across_turns_and_restarts projects::tests::cloud_launch_tests::a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker projects::worker::disconnect::tests::a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit projects::worker::disconnect::tests::a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins projects::worker::disconnect::tests::quoted_values_decide_neither_cause_nor_limit projects::worker::disconnect::tests::private_text_in_a_multiline_value_never_changes_cause_or_limit projects::worker::disconnect::tests::only_recognized_statements_at_the_start_of_a_line_are_read projects::worker::disconnect::tests::a_prompt_that_mentions_streams_keeps_a_real_stream_loss_and_an_echo_stays_generic projects::worker::disconnect::tests::a_limit_is_claimed_only_for_a_verified_capacity_diagnostic projects::worker::disconnect::tests::an_echo_cut_inside_a_word_decides_neither_limit_nor_cause projects::worker::disconnect::tests::exit_closed_output_and_a_stated_loss_are_each_dated_when_seen` |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored | 3 s | `cargo test --locked --lib -- projects::recovery:: --skip t503_` |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored | 5 s | `cargo test --locked --lib -- orchestration::dispatch:: projects::tests::cloud_autopilot_tests:: --skip t503_` |
| T500's named cases, each by its exact name | pass: each of the 3 named tests has its own passing line in the test output: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved | 1 s | `cargo test --locked --lib -- --list`<br>`cargo test --locked --lib -- --exact projects::tests::cloud_autopilot_tests::a_finished_claude_session_releases_its_slot_and_files projects::tests::cloud_autopilot_tests::a_claude_session_is_silent_only_after_its_branch_was_read orchestration::dispatch::capacity_tests::an_unresolved_send_keeps_its_reservations_until_resolved` |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored | 17 s | `cargo test --locked --lib -- projects::autopilot::tests:: projects::autopilot_failure_tests:: --skip t503_` |
| Whole lib suite of the combined tree | pass: 948 tests passed, 0 failed, 13 ignored | 114 s | `cargo test --locked --lib -- --skip t503_` |

Combined regression tests (this harness). What the test output says about each test:
- `t503_interrupted_turn_keeps_cause_receipt_and_reservation_across_restarts`: passed
- `t503_loss_notice_is_written_once_across_recovery_restarts`: passed
- `t503_same_turn_completion_after_a_lost_stream_releases_the_slot`: passed
- `t503_lost_reviewer_is_reported_once_then_its_same_turn_pass_counts`: passed
- `t503_restart_does_not_repeat_the_report_and_a_new_head_is_reviewed_on_its_own`: passed
- `t503_each_lost_reviewer_is_reported_exactly_once`: passed
- `t503_report_cut_off_at_the_claim_or_note_is_made_once_by_the_next_start`: passed
- `t503_failed_local_monitor_with_unknown_outcome_is_not_replaced`: passed
- `t503_stale_verdict_after_a_head_change_gets_no_reminder`: passed

T498's named cases, each by its exact name. What the test output says about each test:
- `a_launch_without_a_task_id_stores_no_path_or_prompt_text`: passed
- `an_echoed_prompt_never_decides_the_cause`: passed
- `a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends`: passed
- `failed_notice_writes_leave_exactly_one_notice_after_restart`: passed
- `cause_survives_restart_and_busy_and_resets_only_on_a_new_turn`: passed
- `one_notice_per_disconnect_episode_also_across_turns_and_restarts`: passed
- `a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker`: passed
- `a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit`: passed
- `a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins`: passed
- `quoted_values_decide_neither_cause_nor_limit`: passed
- `private_text_in_a_multiline_value_never_changes_cause_or_limit`: passed
- `only_recognized_statements_at_the_start_of_a_line_are_read`: passed
- `a_prompt_that_mentions_streams_keeps_a_real_stream_loss_and_an_echo_stays_generic`: passed
- `a_limit_is_claimed_only_for_a_verified_capacity_diagnostic`: passed
- `an_echo_cut_inside_a_word_decides_neither_limit_nor_cause`: passed
- `exit_closed_output_and_a_stated_loss_are_each_dated_when_seen`: passed

T500's named cases, each by its exact name. What the test output says about each test:
- `a_finished_claude_session_releases_its_slot_and_files`: passed
- `a_claude_session_is_silent_only_after_its_branch_was_read`: passed
- `an_unresolved_send_keeps_its_reservations_until_resolved`: passed

Variants found by name in the source of `private_text_in_a_multiline_value_never_changes_cause_or_limit` (T498). That test has its own passing line in this run's output.
`lf`, `crlf`, `escaped`, `unclosed`, `single`, `backtick`, `unquoted`, `em-space`, `no-break-space`, `em-space-stream`, `curly`, `curly-path`, `curly-lines`, `guillemets`, `corner`, `bare-suffix`, `bare-colon`, `pipe`, `curly-plain`, `plain-stream`, `plain-stream-crlf`, `plain-stream-suffix`, `unknown-first`, `plain-sign-in`, `plain`, `plain-crlf`

Variants found by name in the source of `only_recognized_statements_at_the_start_of_a_line_are_read` (T498). That test has its own passing line in this run's output.
`reconnecting.json`
