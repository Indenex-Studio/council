# The reference launcher

Stand-in control. This says something about the suite, nothing about the launcher.

Limits: open 30 s, fail 25 s. Real distrobox script: no. Packaging NOT TESTED. 45 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 4.9 | opened after 0.57 s |
| cold_after_reboot | PASS | 6.9 | opened after 3.03 s |
| delayed_setup | PASS | 13.4 | opened after 9.7 s |
| setup_marker_missing | PASS | 6.8 | opened after 3.13 s |
| log_rate_limited | PASS | 6.7 | opened after 3.0 s |
| started_by_something_else_during_setup | PASS | 8.8 | opened after 4.45 s |
| default_state_folder | PASS | 1.2 | reason container_unhealthy |
| started_by_its_shebang | PASS | 4.8 |  |
| passwd_125_once | PASS | 6.6 | opened after 2.91 s; recovered by itself |
| passwd_125_lasting | PASS | 6.7 | reason container_start_failed; 3 start attempts |
| app_missing | PASS | 0.4 | reason app_missing |
| podman_missing | PASS | 0.1 | reason dependency_missing |
| distrobox_missing | PASS | 0.4 | reason dependency_missing |
| container_missing | PASS | 0.2 | reason container_missing |
| app_library_missing | PASS | 0.6 | reason app_exited_early |
| container_stops_during_setup | PASS | 2.1 | reason container_exited |
| container_unhealthy | PASS | 0.4 | reason container_unhealthy |
| container_paused | PASS | 0.3 | reason container_paused |
| setup_never_finishes | PASS | 20.5 | reason container_init_timeout |
| inspect_hangs | PASS | 4.2 | reason podman_unresponsive |
| start_hangs | PASS | 8.2 | reason podman_unresponsive |
| start_hangs_and_ignores_sigterm | PASS | 8.2 | reason podman_unresponsive |
| exec_hangs | PASS | 4.3 | reason podman_unresponsive |
| logs_hang | PASS | 6.1 | opened after 2.51 s |
| six_launches_cold | PASS | 6.2 |  |
| six_launches_warm | PASS | 4.0 |  |
| six_launches_marker_missing | PASS | 6.1 |  |
| launch_while_open | PASS | 4.5 | opened after 0.34 s; second launch ended |
| parallel_failure_and_retry | PASS | 11.2 |  |
| retry_after_the_app_is_back | PASS | 4.2 |  |
| retry_twice_then_dismiss | PASS | 0.8 | reason app_missing |
| dialog_missing | PASS | 0.4 | fallback kdialog |
| dialog_crashes | PASS | 0.4 | fallback kdialog |
| no_desktop_tools_at_all | PASS | 0.4 |  |
| after_launcher_and_council_were_killed | PASS | 4.5 | opened after 0.35 s |
| after_only_the_launcher_was_killed | PASS | 6.1 | opened after 0.42 s |
| after_a_launcher_killed_during_setup | PASS | 9.3 |  |
| many_workers_and_helpers | PASS | 4.0 | opened after 0.32 s |
| council_runs_but_never_gets_ready | PASS | 9.5 | warns with kdialog |
| update_restarts_council | PASS | 9.1 | opened after 0.4 s; first launcher ended |
| log_leaves_secrets_out | PASS | 6.4 | reason container_start_failed |
| log_leaves_secrets_of_council_out | PASS | 0.6 | reason app_exited_early |
| logs_rotate | PASS | 13.0 | 2 files, 47 kB after 25 failures |
| refuses_other_arguments | PASS | 0.5 |  |
| odd_characters_are_never_a_command | PASS | 0.2 | refuses |
