# T582 38bd5bb8b4929aeb2afbc8899ddc3464286ba0a7, with the failure window of T585 b8a926332fa3ee27882915e2b860728371fb528d

Real launcher and real window program on a synthetic host. KDialog, which draws the window, is a stand-in.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Real failure window program: yes. Packaging NOT TESTED. 50 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.9 | opened after 1.0 s |
| cold_after_reboot | PASS | 9.2 | opened after 4.5 s |
| delayed_setup | PASS | 16.5 | opened after 12.04 s |
| setup_marker_missing | PASS | 9.1 | opened after 4.57 s |
| log_rate_limited | PASS | 9.0 | opened after 4.47 s |
| started_by_something_else_during_setup | PASS | 10.5 | opened after 5.43 s |
| default_state_folder | PASS | 2.6 | told after 1.5 s; reason app_check_failed |
| started_by_its_shebang | PASS | 6.1 |  |
| passwd_125_once | PASS | 9.2 | opened after 4.61 s |
| passwd_125_until_the_user_retries | PASS | 16.0 | reason storage_mount_failure; opened 3.1 s after Retry |
| passwd_125_lasting | PASS | 6.8 | told after 6.3 s; reason storage_mount_failure; 3 start attempts |
| app_missing | PASS | 2.9 | told after 2.1 s; reason app_missing |
| podman_missing | PASS | 0.6 | told after 0.2 s; reason podman_missing |
| distrobox_missing | PASS | 0.6 | told after 0.2 s; reason distrobox_missing |
| container_missing | PASS | 1.0 | told after 0.4 s; reason container_missing |
| app_library_missing | PASS | 3.1 | told after 2.3 s; reason app_dependency_missing |
| container_stops_during_setup | PASS | 2.8 | told after 2.3 s; reason container_exited |
| container_unhealthy | PASS | 120.6 | told after 120.1 s; reason container_unhealthy |
| container_cannot_start_programs | PASS | 2.5 | told after 1.6 s; reason app_check_failed |
| container_paused | PASS | 0.7 | told after 0.3 s; reason container_paused |
| setup_never_finishes | PASS | 120.4 | told after 120.2 s; reason container_init_timeout |
| inspect_hangs | PASS | 31.6 | told after 31.1 s; reason podman_unresponsive |
| start_hangs | PASS | 120.3 | told after 120.1 s; reason container_start_timeout |
| start_hangs_and_ignores_sigterm | PASS | 120.4 | told after 120.1 s; reason container_start_timeout |
| exec_hangs | PASS | 120.5 | told after 120.2 s; reason podman_unresponsive |
| logs_hang | PASS | 7.9 | opened after 3.76 s |
| six_launches_cold | PASS | 7.7 |  |
| six_launches_warm | PASS | 5.2 |  |
| six_launches_marker_missing | PASS | 7.7 |  |
| launch_while_open | PASS | 7.2 | opened after 0.85 s; second launch ended |
| parallel_failure_and_retry | PASS | 23.7 | opened 2.7 s after Retry |
| retry_after_the_app_is_back | PASS | 8.3 | opened 0.7 s after Retry |
| retry_twice_then_dismiss | PASS | 6.3 | told after 1.8 s; told after 1.7 s; told after 1.6 s; reason app_missing; reason app_missing; reason app_missing |
| retry_after_a_timeout_has_its_own_time | PASS | 134.0 | opened 7.5 s after Retry |
| dialog_missing | PASS | 1.5 | fallback kdialog |
| dialog_crashes | PASS | 1.5 | fallback kdialog |
| first_desktop_tools_show_nothing | PASS | 1.6 | fallback xmessage |
| no_desktop_tools_at_all | PASS | 1.4 |  |
| after_launcher_and_council_were_killed | PASS | 5.5 | opened after 0.55 s |
| after_only_the_launcher_was_killed | PASS | 6.2 | opened after 0.55 s |
| after_a_launcher_killed_during_setup | PASS | 10.7 |  |
| after_a_crash_left_its_runtime_files | PASS | 9.3 | opened after 0.94 s |
| many_workers_and_helpers | PASS | 5.4 | opened after 0.54 s; 26 worker processes, 12 worktrees |
| council_runs_but_never_gets_ready | PASS | 49.4 | reason app_not_ready; warns with the dialog |
| update_restarts_council | PASS | 9.4 | opened after 0.69 s; first launcher ended |
| log_leaves_secrets_out | PASS | 5.9 | told after 5.7 s; reason storage_mount_failure |
| log_leaves_secrets_of_council_out | PASS | 7.3 | told after 7.0 s; reason launch_failed; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| logs_rotate | PASS | 176.0 | 11 files, 16 kB after 25 failures |
| refuses_other_arguments | PASS | 2.4 | reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments |
| odd_characters_are_never_a_command | PASS | 0.5 | refuses; reason invalid_arguments |
