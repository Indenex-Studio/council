# T582 2deb03ce702d2f63bd0d257926226a3023321a1e, with the failure window of T585 b8a926332fa3ee27882915e2b860728371fb528d

Real launcher and real window program on a synthetic host. KDialog, which draws the window, is a stand-in.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Real failure window program: yes. Packaging NOT TESTED. 51 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.7 | opened after 0.77 s |
| cold_after_reboot | PASS | 8.9 | opened after 4.16 s |
| delayed_setup | PASS | 15.9 | opened after 11.42 s |
| setup_marker_missing | PASS | 8.5 | opened after 4.08 s |
| log_rate_limited | PASS | 9.0 | opened after 4.2 s |
| started_by_something_else_during_setup | PASS | 10.1 | opened after 5.52 s |
| default_state_folder | PASS | 2.5 | told after 1.5 s; reason app_check_failed |
| started_by_its_shebang | PASS | 5.7 |  |
| passwd_125_once | PASS | 8.9 | opened after 4.12 s |
| passwd_125_until_the_user_retries | PASS | 15.0 | reason storage_mount_failure; opened 2.0 s after Retry |
| passwd_125_lasting | PASS | 6.6 | told after 6.1 s; reason storage_mount_failure; 3 start attempts |
| app_missing | PASS | 2.6 | told after 1.7 s; reason app_missing |
| podman_missing | PASS | 0.3 | told after 0.1 s; reason podman_missing |
| distrobox_missing | PASS | 0.4 | told after 0.1 s; reason distrobox_missing |
| container_missing | PASS | 0.7 | told after 0.3 s; reason container_missing |
| app_library_missing | PASS | 2.2 | told after 1.9 s; reason app_dependency_missing |
| container_stops_during_setup | PASS | 2.5 | told after 2.1 s; reason container_exited |
| container_unhealthy | PASS | 120.4 | told after 120.1 s; reason container_unhealthy |
| container_cannot_start_programs | PASS | 1.6 | told after 1.3 s; reason app_check_failed |
| container_paused | PASS | 0.5 | told after 0.2 s; reason container_paused |
| setup_never_finishes | PASS | 120.4 | told after 120.1 s; reason container_init_timeout |
| inspect_hangs | PASS | 31.2 | told after 30.9 s; reason podman_unresponsive |
| start_hangs | PASS | 120.4 | told after 120.1 s; reason container_start_timeout |
| start_hangs_and_ignores_sigterm | PASS | 120.3 | told after 120.1 s; reason container_start_timeout |
| exec_hangs | PASS | 120.5 | told after 120.1 s; reason podman_unresponsive |
| logs_hang | PASS | 8.1 | opened after 3.93 s |
| six_launches_cold | PASS | 8.3 |  |
| six_launches_warm | PASS | 5.6 |  |
| six_launches_marker_missing | PASS | 7.8 |  |
| launch_while_open | PASS | 7.0 | opened after 0.7 s; second launch ended |
| parallel_failure_and_retry | PASS | 23.0 | opened 2.6 s after Retry |
| parallel_failure_and_close | PASS | 8.1 | reason storage_mount_failure |
| retry_after_the_app_is_back | PASS | 7.5 | opened 0.5 s after Retry |
| retry_twice_then_dismiss | PASS | 5.1 | told after 1.5 s; told after 1.4 s; told after 1.4 s; reason app_missing; reason app_missing; reason app_missing |
| retry_after_a_timeout_has_its_own_time | PASS | 134.1 | opened 7.6 s after Retry |
| dialog_missing | PASS | 1.6 | fallback kdialog |
| dialog_crashes | PASS | 1.7 | fallback kdialog |
| first_desktop_tools_show_nothing | PASS | 1.9 | fallback xmessage |
| no_desktop_tools_at_all | PASS | 1.6 |  |
| after_launcher_and_council_were_killed | PASS | 5.9 | opened after 0.8 s |
| after_only_the_launcher_was_killed | PASS | 6.4 | opened after 0.73 s |
| after_a_launcher_killed_during_setup | PASS | 10.7 |  |
| after_a_crash_left_its_runtime_files | PASS | 9.2 | opened after 0.71 s |
| many_workers_and_helpers | PASS | 5.4 | opened after 0.6 s; 26 worker processes, 12 worktrees |
| council_runs_but_never_gets_ready | PASS | 49.2 | reason app_not_ready; warns with the dialog |
| update_restarts_council | PASS | 9.6 | opened after 0.81 s; first launcher ended |
| log_leaves_secrets_out | PASS | 6.3 | told after 6.1 s; reason storage_mount_failure |
| log_leaves_secrets_of_council_out | PASS | 7.6 | told after 7.2 s; reason launch_failed; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| logs_rotate | PASS | 181.0 | 10 files, 17 kB after 25 failures |
| refuses_other_arguments | PASS | 2.9 | reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments |
| odd_characters_are_never_a_command | PASS | 0.5 | refuses; reason invalid_arguments |
