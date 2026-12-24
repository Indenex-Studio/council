# Combined cloud recovery runs on record

Written by `run.py` from the results in this folder. Do not edit by hand.
A run in which every step passed means the listed commands passed on the listed tree. It is not a
review verdict, and it covers only what the README's test table describes, within its limits.

## Pin set `original`: every step passed

> The pins this task was assigned first. All four branches have since moved; see the refresh set.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `eec25cf4e7cfcb2f795c3f8d3655e61e6b485f06`
- Pins: T498 `d012d33f712cb0df0b92984cb7ac743c065e7938`, T499 `77d268a55a93016e822158dd422b598a63a84069`, T500 `f72bae3ff8843afa5b8e6c332872df98ba86b22c`, T501 `e77f0b279dcf63c98d0c57780ff6d77e698c1180`
- Branches that had moved past their pin when this ran, untested here: T498 (now `51bf21d6a0ee1471cd1011f4d7786f247ee5f4dc`), T499 (now `6bd5e8c236109b66b561357369670c618b7ec2b2`), T500 (now `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`), T501 (now `747ca186bfe77c8894a3fed560c9104d7148d52d`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 14 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498, T499, T500, T501 |
| Combined tree | pass: tree eec25cf4e7cfcb2f795c3f8d3655e61e6b485f06; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) |
| Combined regression tests (this harness) | pass: 5 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 9 tests passed, 0 failed, 0 ignored |
| T501's own tests in the combined tree | pass: 37 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 925 tests passed, 0 failed, 13 ignored |

**Combined tests not run on this pin set** (they describe T501's later fixes, which this pin set does not have. The notice test needs T498's notice mark, which is in T498 from 41e120c on.): `t503_report_cut_off*`, `t503_failed_local_monitor*`, `t503_stale_verdict*`, `t503_loss_notice_is_written_once*`. They are not passes.

This record was made before the runner kept the test output's own line for each test. Which tests ran is known here only from the command, its filters and the counts, and the output can no longer be checked.

Details, commands and times: [original/EVIDENCE.md](original/EVIDENCE.md).

## Pin set `original-late-verdict`: NOT PASSED

> The originally assigned pins and tree once more, this time with the late-verdict test t503_stale_verdict_after_a_head_change_gets_no_reminder left in. The set `original` leaves that test out because it describes a fix T501 made after these pins. Here it runs against the original code, and its result is recorded as it is.

> The other tests left out of `original` stay left out. The whole lib suite is in the `original` record and was not run again for this set.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `eec25cf4e7cfcb2f795c3f8d3655e61e6b485f06`
- Pins: T498 `d012d33f712cb0df0b92984cb7ac743c065e7938`, T499 `77d268a55a93016e822158dd422b598a63a84069`, T500 `f72bae3ff8843afa5b8e6c332872df98ba86b22c`, T501 `e77f0b279dcf63c98d0c57780ff6d77e698c1180`
- Branches that had moved past their pin when this ran, untested here: T498 (now `e6ff751a84850bd9dc9a2679811a5b60fe115307`), T499 (now `6bd5e8c236109b66b561357369670c618b7ec2b2`), T500 (now `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`), T501 (now `747ca186bfe77c8894a3fed560c9104d7148d52d`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 14 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498, T499, T500, T501 |
| Combined tree | pass: tree eec25cf4e7cfcb2f795c3f8d3655e61e6b485f06; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) |
| Combined regression tests (this harness) | **FAIL**: exit code 101; 5 passed, 1 failed, 0 ignored. Failing: projects::autopilot_failure_tests::cloud_recovery_combined_tests::t503_stale_verdict_after_a_head_change_gets_no_reminder |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 9 tests passed, 0 failed, 0 ignored |
| T501's own tests in the combined tree | pass: 37 tests passed, 0 failed, 0 ignored |

**Combined tests not run on this pin set** (the cut-off report and the failed local monitor describe T501's later fixes, and the notice test needs T498's notice mark from 41e120c on. The late verdict is not left out in this set.): `t503_report_cut_off*`, `t503_failed_local_monitor*`, `t503_loss_notice_is_written_once*`. They are not passes.

Failing tests: `projects::autopilot_failure_tests::cloud_recovery_combined_tests::t503_stale_verdict_after_a_head_change_gets_no_reminder`

Details, commands and times: [original-late-verdict/EVIDENCE.md](original-late-verdict/EVIDENCE.md).

## Pin set `refresh`: every step passed

> Pins given by the coordinator after T500 was corrected. T498, T499 and T501 have the same trees as their original pins; only T500's sources differ.

> The coordinator reports known review failures in this T501 revision: duplicate notes on restart, replacement on an ambiguous local failure, and obsolete reminders. This harness does not reproduce or cover them, so a run in which every step passes is not an overall success of the combined change.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `efa178db7da70fd1173eb9b73ce86e30a58e5ad8`
- Pins: T498 `f2c8ab2438c20d1824decb6c3193310529831cba`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `436712fb4086adf0e30f32ae64396f2ac544053a`, T501 `a951dd377ba214528467d6df20f4ba26ea3527a4`
- Branches that had moved past their pin when this ran, untested here: T500 (now `68c16d12ddbf529ec0bc8318bd26db17f443eb28`), T501 (now `aa45e529b0287f0227041b8c61df351b367747d9`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 15 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T500, T501 |
| Combined tree | pass: tree efa178db7da70fd1173eb9b73ce86e30a58e5ad8; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) |
| Combined regression tests (this harness) | pass: 5 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 25 tests passed, 0 failed, 0 ignored |
| T501's own tests in the combined tree | pass: 37 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 926 tests passed, 0 failed, 13 ignored |

This record was made before the runner kept the test output's own line for each test. Which tests ran is known here only from the command, its filters and the counts, and the output can no longer be checked.

Details, commands and times: [refresh/EVIDENCE.md](refresh/EVIDENCE.md).

## Pin set `refresh-10`: every step passed

> Pins given by the coordinator after T498's commit 7535fb81: a prompt that mentions streams no longer hides a real stream loss, and an echoed prompt stays generic. T499, T500 and T501 are as in refresh-9b.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `061f9e6a176181fc144a6c56ab5748d7ec96ce4d`
- Pins: T498 `7535fb815348f4f3bc52d8fbb1a7fe3708fc1d92`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Branches that had moved past their pin when this ran, untested here: T498 (now `157c78627f60ec6d6591533c4d49e658c64aa1d0`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 |
| Combined tree | pass: tree 061f9e6a176181fc144a6c56ab5748d7ec96ce4d; each changed path equals its branch; 27 named variants found in the source of their tests |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, each with its own passing line in the test output; 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 25 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: each of the 13 named tests has its own passing line in the test output: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins, quoted_values_decide_neither_cause_nor_limit, private_text_in_a_multiline_value_never_changes_cause_or_limit, only_recognized_statements_at_the_start_of_a_line_are_read, a_prompt_that_mentions_streams_keeps_a_real_stream_loss_and_an_echo_stays_generic |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: each of the 3 named tests has its own passing line in the test output: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 945 tests passed, 0 failed, 13 ignored |

Details, commands and times: [refresh-10/EVIDENCE.md](refresh-10/EVIDENCE.md).

## Pin set `refresh-11`: every step passed

> Pins given by the coordinator after T498's commit 47902e92: a limit is stated only for a diagnostic verified as a capacity refusal. T499, T500 and T501 are as in refresh-10.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `fb99b643709399b1d83509eae6277f0584847087`
- Pins: T498 `47902e92a87223651ec9abf8e25a2cfdbbc8cef1`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; each branch on origin is at its pin |
| Combined tree | pass: tree fb99b643709399b1d83509eae6277f0584847087; each changed path equals its branch; 27 named variants found in the source of their tests |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, each with its own passing line in the test output; 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 26 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: each of the 14 named tests has its own passing line in the test output: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins, quoted_values_decide_neither_cause_nor_limit, private_text_in_a_multiline_value_never_changes_cause_or_limit, only_recognized_statements_at_the_start_of_a_line_are_read, a_prompt_that_mentions_streams_keeps_a_real_stream_loss_and_an_echo_stays_generic, a_limit_is_claimed_only_for_a_verified_capacity_diagnostic |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: each of the 3 named tests has its own passing line in the test output: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 946 tests passed, 0 failed, 13 ignored |

Details, commands and times: [refresh-11/EVIDENCE.md](refresh-11/EVIDENCE.md).

## Pin set `refresh-12`: every step passed

> Pins given by the coordinator after T498's commit f01d403d: an echo cut inside a word decides neither limit nor cause, and an exit, closed output and a stated loss are each dated when seen. T499, T500 and T501 are as in refresh-11.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `a0ac662eab38d435b6d9346b63de79e9e58d7acd`
- Pins: T498 `f01d403d709e26337a80de3aae80807506e358fb`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; each branch on origin is at its pin |
| Combined tree | pass: tree a0ac662eab38d435b6d9346b63de79e9e58d7acd; each changed path equals its branch; 27 named variants found in the source of their tests |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, each with its own passing line in the test output; 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 28 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: each of the 16 named tests has its own passing line in the test output: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins, quoted_values_decide_neither_cause_nor_limit, private_text_in_a_multiline_value_never_changes_cause_or_limit, only_recognized_statements_at_the_start_of_a_line_are_read, a_prompt_that_mentions_streams_keeps_a_real_stream_loss_and_an_echo_stays_generic, a_limit_is_claimed_only_for_a_verified_capacity_diagnostic, an_echo_cut_inside_a_word_decides_neither_limit_nor_cause, exit_closed_output_and_a_stated_loss_are_each_dated_when_seen |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: each of the 3 named tests has its own passing line in the test output: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 948 tests passed, 0 failed, 13 ignored |

Details, commands and times: [refresh-12/EVIDENCE.md](refresh-12/EVIDENCE.md).

## Pin set `refresh-2`: every step passed

> Pins given by the coordinator after T501's fixes and a further T500 change. T498 and T499 are as in the refresh set.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `409358f9340418a0ae4aadd77f64c8a44eb4bcc4`
- Pins: T498 `f2c8ab2438c20d1824decb6c3193310529831cba`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `0ca5f413c1ccfc073249564da2371ee3181cead2`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Branches that had moved past their pin when this ran, untested here: T500 (now `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 15 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T500 |
| Combined tree | pass: tree 409358f9340418a0ae4aadd77f64c8a44eb4bcc4; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) |
| Combined regression tests (this harness) | pass: 8 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 25 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 2 named tests ran and passed: a_finished_or_silent_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 931 tests passed, 0 failed, 13 ignored |

This record was made before the runner kept the test output's own line for each test. Which tests ran is known here only from the command, its filters and the counts, and the output can no longer be checked.

Details, commands and times: [refresh-2/EVIDENCE.md](refresh-2/EVIDENCE.md).

## Pin set `refresh-3`: NOT PASSED

> Pins given by the coordinator after T500's fix for an interrupted send. T498, T499 and T501 are as in refresh-2.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `e70a6e99738afb7da1977ad4c73e2c0224447323`
- Pins: T498 `f2c8ab2438c20d1824decb6c3193310529831cba`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Branches that had moved past their pin when this ran, untested here: T498 (now `41e120c13045f5da2098fa582c6bcd21c7aaf4e3`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 15 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 |
| Combined tree | pass: tree e70a6e99738afb7da1977ad4c73e2c0224447323; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) |
| Combined regression tests (this harness) | pass: 8 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | **FAIL**: 2 of 3 named tests ran |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 933 tests passed, 0 failed, 13 ignored |

This record was made before the runner kept the test output's own line for each test. Which tests ran is known here only from the command, its filters and the counts, and the output can no longer be checked.

Details, commands and times: [refresh-3/EVIDENCE.md](refresh-3/EVIDENCE.md).

## Pin set `refresh-3b`: every step passed

> The refresh-3 pins again, with one of T500's named cases under the name it has at this pin: dc45f9fa restored a_finished_claude_session_releases_its_slot_and_files. The refresh-3 run looked for the older name, found 2 of 3, and is kept as it was recorded.

> T498 had moved on when this set was run; refresh-4 holds its newer commit.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `e70a6e99738afb7da1977ad4c73e2c0224447323`
- Pins: T498 `f2c8ab2438c20d1824decb6c3193310529831cba`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Branches that had moved past their pin when this ran, untested here: T498 (now `3b7077bfc2f8567e8cdad2147ea21de5148e8a2f`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 15 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 |
| Combined tree | pass: tree e70a6e99738afb7da1977ad4c73e2c0224447323; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) |
| Combined regression tests (this harness) | pass: 8 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 8 tests passed, 0 failed, 0 ignored |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 933 tests passed, 0 failed, 13 ignored |

**Combined tests not run on this pin set** (T498 at this pin keeps no mark of its notice in the disconnect record, which this test reads. It applies from T498 41e120c on.): `t503_loss_notice_is_written_once*`. They are not passes.

This record was made before the runner kept the test output's own line for each test. Which tests ran is known here only from the command, its filters and the counts, and the output can no longer be checked.

Details, commands and times: [refresh-3b/EVIDENCE.md](refresh-3b/EVIDENCE.md).

## Pin set `refresh-4`: every step passed

> Pins given by the coordinator after T498 changed the disconnect record and its notices: errors of a launch without a task ID quote nothing the launcher printed, and each lost stream gets one notice, remembered in the record.

> T498's commit 3b7077bf has the same tree as 41e120c1, which the coordinator named first. T499, T500 and T501 are as in refresh-3.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `cdde184f206ac3d330239b06506f406bf68107cf`
- Pins: T498 `3b7077bfc2f8567e8cdad2147ea21de5148e8a2f`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 15 changed paths, none shared; each branch on origin is at its pin |
| Combined tree | pass: tree cdde184f206ac3d330239b06506f406bf68107cf; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (15 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 11 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: all 4 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, launcher_text_is_reduced_to_fixed_words_or_masked, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 936 tests passed, 0 failed, 13 ignored |

This record was made before the runner kept the test output's own line for each test. Which tests ran is known here only from the command, its filters and the counts, and the output can no longer be checked.

Details, commands and times: [refresh-4/EVIDENCE.md](refresh-4/EVIDENCE.md).

## Pin set `refresh-5`: NOT PASSED

> Pins given by the coordinator after T498 fixed four review findings (c8274652): the cause of a launch without a task ID, an echoed prompt, the time of a cause, and notices whose write failed. T498 now also changes one assertion in the existing projects/tests/cloud_launch_tests.rs. T499, T500 and T501 are as in refresh-4.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `8541ed912a8d0799d165f409307361551d637a48`
- Pins: T498 `c8274652b37af470a941b35ac238289b9e05a511`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; each branch on origin is at its pin |
| Combined tree | pass: tree 8541ed912a8d0799d165f409307361551d637a48; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | **FAIL**: exit code 101; 8 passed, 1 failed, 0 ignored. Failing: projects::autopilot_failure_tests::cloud_recovery_combined_tests::t503_loss_notice_is_written_once_across_recovery_restarts |
| T498's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: all 7 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 939 tests passed, 0 failed, 13 ignored |

This record was made before the runner kept the test output's own line for each test. Which tests ran is known here only from the command, its filters and the counts, and the output can no longer be checked.

Failing tests: `projects::autopilot_failure_tests::cloud_recovery_combined_tests::t503_loss_notice_is_written_once_across_recovery_restarts`

Details, commands and times: [refresh-5/EVIDENCE.md](refresh-5/EVIDENCE.md).

## Pin set `refresh-5b`: every step passed

> The refresh-5 pins again after a correction to this harness's own notice test. In the refresh-5 run that test timed out in its last control, which removed the record's notice mark and waited for a second notice. T498 at c8274652 finds the existing notice by its reference and writes none, as its own tests require. The control now removes the notice and the mark together. The refresh-5 record is kept as it ran.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `8541ed912a8d0799d165f409307361551d637a48`
- Pins: T498 `c8274652b37af470a941b35ac238289b9e05a511`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Branches that had moved past their pin when this ran, untested here: T498 (now `51bf21d6a0ee1471cd1011f4d7786f247ee5f4dc`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 |
| Combined tree | pass: tree 8541ed912a8d0799d165f409307361551d637a48; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: all 7 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 939 tests passed, 0 failed, 13 ignored |

This record was made before the runner kept the test output's own line for each test. Which tests ran is known here only from the command, its filters and the counts, and the output can no longer be checked.

Details, commands and times: [refresh-5b/EVIDENCE.md](refresh-5b/EVIDENCE.md).

## Pin set `refresh-6`: every step passed

> Pins given by the coordinator after T498's commit 87195ff9: only the structure of a diagnostic is trusted, and a task ID learned late in the same turn is bound to the record. T499, T500 and T501 are as in refresh-5b.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `90fed09c64808db6417e0aed6da3432cc9405fe2`
- Pins: T498 `87195ff9d2f0e8871f4ee07f64d6599c3bb69a76`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Branches that had moved past their pin when this ran, untested here: T498 (now `a376899a589236cb43b3960bc23a59638164b5c5`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 |
| Combined tree | pass: tree 90fed09c64808db6417e0aed6da3432cc9405fe2; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 22 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: all 9 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 942 tests passed, 0 failed, 13 ignored |

Details, commands and times: [refresh-6/EVIDENCE.md](refresh-6/EVIDENCE.md).

## Pin set `refresh-7`: every step passed

> Pins given by the coordinator after T498's commit e6ff751a, which adds a case for quoted values in a diagnostic. T499, T500 and T501 are as in refresh-6.

> First set run with the runner that never asks git to prune worktrees.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `019798e02d7e8f8448fae207f5be48e2298c4c6f`
- Pins: T498 `e6ff751a84850bd9dc9a2679811a5b60fe115307`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; each branch on origin is at its pin |
| Combined tree | pass: tree 019798e02d7e8f8448fae207f5be48e2298c4c6f; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 23 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: all 10 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins, quoted_values_decide_neither_cause_nor_limit |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 943 tests passed, 0 failed, 13 ignored |

Details, commands and times: [refresh-7/EVIDENCE.md](refresh-7/EVIDENCE.md).

## Pin set `refresh-8`: every step passed

> Pins given by the coordinator after T498's commit ca90ddbb, which handles private text in multiline values and Unicode spaces (U+2003, U+00A0) in a diagnostic. T499, T500 and T501 are as in refresh-7.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `72e9d3d58ebf2a7371990c918337aaae654c51a2`
- Pins: T498 `ca90ddbb1aa8e9672ce2e80e0bb76eef5589d31d`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; each branch on origin is at its pin |
| Combined tree | pass: tree 72e9d3d58ebf2a7371990c918337aaae654c51a2; each changed path equals its branch |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 24 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: all 12 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins, quoted_values_decide_neither_cause_nor_limit, private_text_in_a_multiline_value_never_changes_cause_or_limit, only_the_launchers_own_words_are_classified_and_none_of_them_is_kept |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 944 tests passed, 0 failed, 13 ignored |

Details, commands and times: [refresh-8/EVIDENCE.md](refresh-8/EVIDENCE.md).

## Pin set `refresh-9`: every step passed

> Pins given by the coordinator after T498's commit 392e7534, which reads only fixed launcher statements from a diagnostic. T499, T500 and T501 are as in refresh-8.

> T498 renamed its classification test to only_recognized_statements_at_the_start_of_a_line_are_read at this pin.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `2e9aab4394dca4f63eaf63370c011b3477e576c6`
- Pins: T498 `392e753440c5abc95528c7bab6915c20c088289e`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; each branch on origin is at its pin |
| Combined tree | pass: tree 2e9aab4394dca4f63eaf63370c011b3477e576c6; each changed path equals its branch; 26 named variants found in the source of their tests |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 24 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: all 12 named tests ran and passed: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins, quoted_values_decide_neither_cause_nor_limit, private_text_in_a_multiline_value_never_changes_cause_or_limit, only_recognized_statements_at_the_start_of_a_line_are_read |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: all 3 named tests ran and passed: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 944 tests passed, 0 failed, 13 ignored |

Details, commands and times: [refresh-9/EVIDENCE.md](refresh-9/EVIDENCE.md).

## Pin set `refresh-9b`: every step passed

> The refresh-9 pins again, run with the runner that reports a test as run only from that test's own line in the test output. The code under test is the same as in refresh-9; what differs is how the result is recorded.

> T498's later commits on origin change no file against 392e7534.

- Base `c45a010dda2375b9f3190a3978b3146677b08b1e`, combined tree `2e9aab4394dca4f63eaf63370c011b3477e576c6`
- Pins: T498 `392e753440c5abc95528c7bab6915c20c088289e`, T499 `6bd5e8c236109b66b561357369670c618b7ec2b2`, T500 `dc45f9fa7de61dacd3a2fce4ae165ab4d200c8e6`, T501 `747ca186bfe77c8894a3fed560c9104d7148d52d`
- Branches that had moved past their pin when this ran, untested here: T498 (now `7535fb815348f4f3bc52d8fbb1a7fe3708fc1d92`)
- Missing tools: none

| Step | Result |
|---|---|
| Tools | pass: git version 2.43.0, cargo 1.97.0 (c980f4866 2026-06-30), rustc 1.97.0 (2d8144b78 2026-07-07), Python 3.13.18, sh present, v22.24.0, 10.9.9, 10.9.9 |
| Pins and paths | pass: 4 pins on base c45a010dda23, 16 changed paths, none shared; moved past its pin on origin, with the pin still in its history: T498 |
| Combined tree | pass: tree 2e9aab4394dca4f63eaf63370c011b3477e576c6; each changed path equals its branch; 26 named variants found in the source of their tests |
| Test overlay | pass: 2 files added, 3 lines appended to a test-only module; no production source changed |
| Front end for embedding | pass: front end built for embedding |
| Compilation of every target | pass: library, app binary and 4 test executables compiled (17 warning lines) |
| Combined regression tests (this harness) | pass: 9 tests passed, each with its own passing line in the test output; 0 failed, 0 ignored |
| T498's own tests in the combined tree | pass: 24 tests passed, 0 failed, 0 ignored |
| T498's named cases, each by its exact name | pass: each of the 12 named tests has its own passing line in the test output: a_launch_without_a_task_id_stores_no_path_or_prompt_text, an_echoed_prompt_never_decides_the_cause, a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends, failed_notice_writes_leave_exactly_one_notice_after_restart, cause_survives_restart_and_busy_and_resets_only_on_a_new_turn, one_notice_per_disconnect_episode_also_across_turns_and_restarts, a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker, a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit, a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins, quoted_values_decide_neither_cause_nor_limit, private_text_in_a_multiline_value_never_changes_cause_or_limit, only_recognized_statements_at_the_start_of_a_line_are_read |
| T499's own tests in the combined tree | pass: 19 tests passed, 0 failed, 0 ignored |
| T500's own tests in the combined tree | pass: 27 tests passed, 0 failed, 0 ignored |
| T500's named cases, each by its exact name | pass: each of the 3 named tests has its own passing line in the test output: a_finished_claude_session_releases_its_slot_and_files, a_claude_session_is_silent_only_after_its_branch_was_read, an_unresolved_send_keeps_its_reservations_until_resolved |
| T501's own tests in the combined tree | pass: 42 tests passed, 0 failed, 0 ignored |
| Whole lib suite of the combined tree | pass: 944 tests passed, 0 failed, 13 ignored |

Details, commands and times: [refresh-9b/EVIDENCE.md](refresh-9b/EVIDENCE.md).

## Limitations

- The CLIs are stand-ins. No provider, account or network was used, and no real `codex` or `claude` ran.
- A restart is a second application state on the same or a copied database, not a process exit.
- The 45 minute reporting bound is crossed by back-dating the saved times of a record the real code wrote.
- Model routing is set aside for the reviewer's lost turn, which is a follow-up turn, not a first turn.
- Claude web sessions beside these workers, the app window, and the release build are not covered.
- Results are for the pinned commits only. See the README for the observations the tests record and for the full limits.
