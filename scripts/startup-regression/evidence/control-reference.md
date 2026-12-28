# The reference launcher

Stand-in control. This says something about the suite, nothing about the launcher.

Limits: open 12 s, fail 25 s. Real distrobox script: no. Real failure window program: no. Packaging NOT TESTED. 50 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 4.6 | opened after 0.65 s |
| cold_after_reboot | PASS | 6.8 | opened after 2.97 s |
| delayed_setup | PASS | 13.6 | opened after 9.87 s |
| setup_marker_missing | PASS | 6.4 | opened after 2.68 s |
| log_rate_limited | PASS | 6.7 | opened after 3.02 s |
| started_by_something_else_during_setup | PASS | 8.7 | opened after 4.61 s |
| default_state_folder | PASS | 0.8 | told after 0.5 s; reason app_check_failed |
| started_by_its_shebang | PASS | 4.5 |  |
| passwd_125_once | PASS | 6.8 | opened after 2.98 s |
| passwd_125_until_the_user_retries | PASS | 14.1 | reason container_start_failed; opened 1.8 s after Retry |
| passwd_125_lasting | PASS | 6.5 | told after 6.4 s; reason container_start_failed; 3 start attempts |
| app_missing | PASS | 0.4 | told after 0.3 s; reason app_missing |
| podman_missing | PASS | 0.2 | told after 0.1 s; reason podman_missing |
| distrobox_missing | PASS | 0.5 | told after 0.4 s; reason distrobox_missing |
| container_missing | PASS | 0.2 | told after 0.2 s; reason container_missing |
| app_library_missing | PASS | 0.5 | told after 0.4 s; reason app_dependency_missing |
| container_stops_during_setup | PASS | 2.0 | told after 1.9 s; reason container_exited |
| container_unhealthy | PASS | 0.3 | told after 0.2 s; reason container_unhealthy |
| container_cannot_start_programs | PASS | 0.7 | told after 0.3 s; reason app_check_failed |
| container_paused | PASS | 0.3 | told after 0.2 s; reason container_paused |
| setup_never_finishes | PASS | 20.6 | told after 20.4 s; reason container_init_timeout |
| inspect_hangs | PASS | 4.3 | told after 4.2 s; reason podman_unresponsive |
| start_hangs | PASS | 8.3 | told after 8.2 s; reason container_start_timeout |
| start_hangs_and_ignores_sigterm | PASS | 8.3 | told after 8.2 s; reason container_start_timeout |
| exec_hangs | PASS | 4.4 | told after 4.3 s; reason podman_unresponsive |
| logs_hang | PASS | 6.6 | opened after 2.99 s |
| six_launches_cold | PASS | 6.5 |  |
| six_launches_warm | PASS | 4.2 |  |
| six_launches_marker_missing | PASS | 6.3 |  |
| launch_while_open | PASS | 6.1 | opened after 0.46 s; second launch ended |
| parallel_failure_and_retry | PASS | 21.6 | opened 1.6 s after Retry |
| retry_after_the_app_is_back | PASS | 5.5 | opened 0.5 s after Retry |
| retry_twice_then_dismiss | PASS | 0.9 | told after 0.3 s; told after 0.3 s; told after 0.2 s; reason app_missing; reason app_missing; reason app_missing |
| retry_after_a_timeout_has_its_own_time | PASS | 31.5 | opened 5.5 s after Retry |
| dialog_missing | PASS | 0.4 | fallback kdialog |
| dialog_crashes | PASS | 0.5 | fallback kdialog |
| first_desktop_tools_show_nothing | PASS | 0.6 | fallback notify-send |
| no_desktop_tools_at_all | PASS | 0.4 |  |
| after_launcher_and_council_were_killed | PASS | 4.7 | opened after 0.49 s |
| after_only_the_launcher_was_killed | PASS | 6.3 | opened after 0.52 s |
| after_a_launcher_killed_during_setup | PASS | 9.3 |  |
| after_a_crash_left_its_runtime_files | PASS | 7.4 | opened after 0.45 s |
| many_workers_and_helpers | PASS | 4.6 | opened after 0.43 s; 26 worker processes, 12 worktrees |
| council_runs_but_never_gets_ready | PASS | 9.6 | warns with kdialog |
| update_restarts_council | PASS | 9.1 | opened after 0.44 s; first launcher ended |
| log_leaves_secrets_out | PASS | 6.4 | told after 6.4 s; reason container_start_failed |
| log_leaves_secrets_of_council_out | PASS | 0.7 | told after 0.6 s; reason app_exited_early |
| logs_rotate | PASS | 15.5 | 2 files, 49 kB after 25 failures |
| refuses_other_arguments | PASS | 0.6 |  |
| odd_characters_are_never_a_command | PASS | 0.2 | refuses; reason invalid_arguments |
