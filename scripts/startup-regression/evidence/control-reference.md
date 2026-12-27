# The reference launcher

Stand-in control. This says something about the suite, nothing about the launcher.

Limits: open 30 s, fail 25 s. Real distrobox script: no. Packaging: NOT TESTED. 45 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 4.5 | opened after 0.57 s |
| cold_after_reboot | PASS | 6.7 | opened after 2.99 s |
| delayed_setup | PASS | 14.1 | opened after 9.83 s |
| setup_marker_missing | PASS | 7.1 | opened after 3.02 s |
| log_rate_limited | PASS | 6.7 | opened after 2.95 s |
| started_by_something_else_during_setup | PASS | 8.5 | opened after 4.59 s |
| default_state_folder | PASS | 0.9 | reason container_unhealthy |
| started_by_its_shebang | PASS | 4.6 |  |
| passwd_125_once | PASS | 6.6 | opened after 2.89 s; recovered by itself |
| passwd_125_lasting | PASS | 7.1 | reason container_start_failed; 3 start attempts |
| app_missing | PASS | 0.4 | reason app_missing |
| podman_missing | PASS | 0.1 | reason dependency_missing |
| distrobox_missing | PASS | 0.4 | reason dependency_missing |
| container_missing | PASS | 0.2 | reason container_missing |
| app_library_missing | PASS | 0.6 | reason app_exited_early |
| container_stops_during_setup | PASS | 1.9 | reason container_exited |
| container_unhealthy | PASS | 0.5 | reason container_unhealthy |
| container_paused | PASS | 0.3 | reason container_paused |
| setup_never_finishes | PASS | 20.5 | reason container_init_timeout |
| inspect_hangs | PASS | 4.2 | reason podman_unresponsive |
| start_hangs | PASS | 8.3 | reason podman_unresponsive |
| start_hangs_and_ignores_sigterm | PASS | 8.4 | reason podman_unresponsive |
| exec_hangs | PASS | 4.6 | reason podman_unresponsive |
| logs_hang | PASS | 6.8 | opened after 2.76 s |
| six_launches_cold | PASS | 6.9 |  |
| six_launches_warm | PASS | 4.1 |  |
| six_launches_marker_missing | PASS | 6.5 |  |
| launch_while_open | PASS | 4.8 | opened after 0.4 s; second launch ended |
| parallel_failure_and_retry | PASS | 11.4 |  |
| retry_after_the_app_is_back | PASS | 4.2 |  |
| retry_twice_then_dismiss | PASS | 1.2 | reason app_missing |
| dialog_missing | PASS | 0.5 | fallback kdialog |
| dialog_crashes | PASS | 0.8 | fallback kdialog |
| no_desktop_tools_at_all | PASS | 0.4 |  |
| after_launcher_and_council_were_killed | PASS | 4.7 | opened after 0.46 s |
| after_only_the_launcher_was_killed | PASS | 6.2 | opened after 0.5 s |
| after_a_launcher_killed_during_setup | PASS | 9.1 |  |
| many_workers_and_helpers | PASS | 4.1 | opened after 0.35 s |
| council_runs_but_never_gets_ready | PASS | 26.7 | says nothing |
| update_restarts_council | PASS | 9.3 | opened after 0.43 s; first launcher ended |
| log_leaves_secrets_out | PASS | 6.5 | reason container_start_failed |
| log_leaves_secrets_of_council_out | PASS | 0.7 | reason app_exited_early |
| logs_rotate | PASS | 13.0 | 1 files, 108 kB after 25 failures |
| refuses_other_arguments | PASS | 0.6 |  |
| odd_characters_are_never_a_command | PASS | 0.2 | refuses |
