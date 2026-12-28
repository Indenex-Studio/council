# commit db68bb917a531fd66124fa48e63e6752473b5235, tree 9b844b9b746e6d16383b1e7ce522c43eace28168

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Packaging NOT TESTED. 45 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.1 | opened after 1.02 s |
| cold_after_reboot | PASS | 8.0 | opened after 4.27 s |
| delayed_setup | PASS | 16.5 | opened after 12.74 s |
| setup_marker_missing | PASS | 8.2 | opened after 4.43 s |
| log_rate_limited | PASS | 7.9 | opened after 4.23 s |
| started_by_something_else_during_setup | PASS | 10.0 | opened after 6.17 s |
| default_state_folder | PASS | 2.3 | reason app_check_failed |
| started_by_its_shebang | PASS | 5.1 |  |
| passwd_125_once | PASS | 7.9 | opened after 4.15 s; recovered by itself |
| passwd_125_lasting | PASS | 6.7 | reason storage_mount_failure; 3 start attempts |
| app_missing | PASS | 2.5 | reason app_missing |
| podman_missing | PASS | 0.2 | reason podman_missing |
| distrobox_missing | PASS | 0.3 | reason distrobox_missing |
| container_missing | PASS | 0.6 | reason container_missing |
| app_library_missing | PASS | 3.1 | reason app_dependency_missing |
| container_stops_during_setup | PASS | 2.2 | reason container_exited |
| container_unhealthy | PASS | 120.2 | reason container_unhealthy |
| container_paused | PASS | 0.2 | reason container_paused |
| setup_never_finishes | PASS | 120.1 | reason container_init_timeout |
| inspect_hangs | PASS | 31.1 | reason podman_unresponsive |
| start_hangs | PASS | 120.2 | reason container_start_timeout |
| start_hangs_and_ignores_sigterm | PASS | 120.2 | reason container_start_timeout |
| exec_hangs | PASS | 120.2 | reason podman_unresponsive |
| logs_hang | PASS | 8.5 | opened after 4.93 s |
| six_launches_cold | PASS | 7.3 |  |
| six_launches_warm | PASS | 4.8 |  |
| six_launches_marker_missing | PASS | 6.7 |  |
| launch_while_open | PASS | 4.9 | opened after 0.75 s; second launch ended |
| parallel_failure_and_retry | PASS | 13.2 |  |
| retry_after_the_app_is_back | PASS | 6.8 |  |
| retry_twice_then_dismiss | PASS | 6.9 | reason app_missing |
| dialog_missing | PASS | 1.6 | fallback kdialog |
| dialog_crashes | PASS | 2.9 | fallback kdialog |
| no_desktop_tools_at_all | PASS | 2.7 |  |
| after_launcher_and_council_were_killed | PASS | 5.9 | opened after 1.16 s |
| after_only_the_launcher_was_killed | PASS | 7.1 | opened after 1.26 s |
| after_a_launcher_killed_during_setup | PASS | 10.8 |  |
| many_workers_and_helpers | PASS | 4.2 | opened after 0.52 s |
| council_runs_but_never_gets_ready | PASS | 49.4 | warns with the dialog |
| update_restarts_council | PASS | 10.4 | opened after 1.38 s; first launcher ended |
| log_leaves_secrets_out | PASS | 6.8 | reason storage_mount_failure |
| log_leaves_secrets_of_council_out | PASS | 7.7 | reason launch_failed; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| logs_rotate | PASS | 168.5 | 11 files, 15 kB after 25 failures |
| refuses_other_arguments | PASS | 1.5 |  |
| odd_characters_are_never_a_command | PASS | 0.3 | refuses |
