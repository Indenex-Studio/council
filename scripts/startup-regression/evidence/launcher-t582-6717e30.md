# commit 6717e30216b505ee8e1712cb51a920226ba2d8c0, tree bf487a05f55cc4d660623e44ea0a5e6d4d971cf3

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Packaging NOT TESTED. 47 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 6.2 | opened after 1.11 s |
| cold_after_reboot | PASS | 8.2 | opened after 3.88 s |
| delayed_setup | PASS | 16.1 | opened after 11.55 s |
| setup_marker_missing | PASS | 8.5 | opened after 4.05 s |
| log_rate_limited | PASS | 8.6 | opened after 4.12 s |
| started_by_something_else_during_setup | PASS | 10.5 | opened after 5.36 s |
| default_state_folder | PASS | 2.6 | reason app_check_failed |
| started_by_its_shebang | PASS | 6.3 |  |
| passwd_125_once | PASS | 8.6 | opened after 4.15 s; recovered by itself |
| passwd_125_lasting | PASS | 6.4 | reason storage_mount_failure; 3 start attempts |
| app_missing | PASS | 1.7 | reason app_missing |
| podman_missing | PASS | 0.2 | reason podman_missing |
| distrobox_missing | PASS | 0.2 | reason distrobox_missing |
| container_missing | PASS | 0.3 | reason container_missing |
| app_library_missing | PASS | 1.9 | reason app_dependency_missing |
| container_stops_during_setup | PASS | 2.1 | reason container_exited |
| container_unhealthy | PASS | 120.3 | reason container_unhealthy |
| container_cannot_start_programs | PASS | 1.4 | reason app_check_failed |
| container_paused | PASS | 0.3 | reason container_paused |
| setup_never_finishes | PASS | 120.2 | reason container_init_timeout |
| inspect_hangs | PASS | 30.9 | reason podman_unresponsive |
| start_hangs | PASS | 120.2 | reason container_start_timeout |
| start_hangs_and_ignores_sigterm | PASS | 120.2 | reason container_start_timeout |
| exec_hangs | PASS | 120.3 | reason podman_unresponsive |
| logs_hang | PASS | 8.0 | opened after 3.71 s |
| six_launches_cold | PASS | 8.0 |  |
| six_launches_warm | PASS | 4.9 |  |
| six_launches_marker_missing | PASS | 7.9 |  |
| launch_while_open | PASS | 4.9 | opened after 0.58 s; second launch ended |
| parallel_failure_and_retry | PASS | 12.4 |  |
| retry_after_the_app_is_back | PASS | 6.2 |  |
| retry_twice_then_dismiss | PASS | 4.5 | reason app_missing |
| dialog_missing | PASS | 1.6 | fallback kdialog |
| dialog_crashes | PASS | 1.6 | fallback kdialog |
| first_desktop_tools_show_nothing | PASS | 1.7 | fallback xmessage |
| no_desktop_tools_at_all | PASS | 1.5 |  |
| after_launcher_and_council_were_killed | PASS | 5.5 | opened after 0.58 s |
| after_only_the_launcher_was_killed | PASS | 6.3 | opened after 0.6 s |
| after_a_launcher_killed_during_setup | PASS | 10.4 |  |
| many_workers_and_helpers | PASS | 4.8 | opened after 0.53 s |
| council_runs_but_never_gets_ready | PASS | 50.1 | warns with the dialog |
| update_restarts_council | PASS | 9.3 | opened after 0.61 s; first launcher ended |
| log_leaves_secrets_out | PASS | 5.9 | reason storage_mount_failure |
| log_leaves_secrets_of_council_out | PASS | 7.0 | reason launch_failed; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| logs_rotate | PASS | 170.3 | 11 files, 15 kB after 25 failures |
| refuses_other_arguments | PASS | 1.3 |  |
| odd_characters_are_never_a_command | PASS | 0.2 | refuses |
