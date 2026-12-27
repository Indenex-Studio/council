# commit 6f07951049acadfc40cdeae906a98767a5efc32b, tree 84bbc2344202f7935ea0dc548798ed7c0bcc21d9

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Packaging: NOT TESTED. 45 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.3 | opened after 1.31 s |
| cold_after_reboot | PASS | 7.9 | opened after 3.95 s |
| delayed_setup | PASS | 15.3 | opened after 11.51 s |
| setup_marker_missing | PASS | 7.4 | opened after 3.8 s |
| log_rate_limited | PASS | 7.9 | opened after 3.88 s |
| started_by_something_else_during_setup | PASS | 9.8 | opened after 5.01 s |
| default_state_folder | PASS | 2.7 | reason container_user_missing |
| started_by_its_shebang | PASS | 5.5 |  |
| passwd_125_once | PASS | 7.6 | opened after 3.76 s; recovered by itself |
| passwd_125_lasting | PASS | 6.4 | reason storage_mount_failure; 3 start attempts |
| app_missing | PASS | 1.5 | reason app_missing |
| podman_missing | PASS | 0.2 | reason podman_missing |
| distrobox_missing | PASS | 0.2 | reason distrobox_missing |
| container_missing | PASS | 0.3 | reason container_missing |
| app_library_missing | PASS | 1.7 | reason app_dependency_missing |
| container_stops_during_setup | PASS | 1.9 | reason container_exited |
| container_unhealthy | PASS | 120.2 | reason container_unhealthy |
| container_paused | PASS | 0.2 | reason container_paused |
| setup_never_finishes | PASS | 120.2 | reason container_init_timeout |
| inspect_hangs | PASS | 30.9 | reason podman_unresponsive |
| start_hangs | PASS | 120.1 | reason container_start_timeout |
| start_hangs_and_ignores_sigterm | PASS | 120.2 | reason container_start_timeout |
| exec_hangs | PASS | 120.2 | reason podman_unresponsive |
| logs_hang | PASS | 7.0 | opened after 3.37 s |
| six_launches_cold | PASS | 6.9 |  |
| six_launches_warm | PASS | 4.3 |  |
| six_launches_marker_missing | PASS | 6.9 |  |
| launch_while_open | PASS | 4.8 | opened after 0.57 s; second launch ended |
| parallel_failure_and_retry | PASS | 11.6 |  |
| retry_after_the_app_is_back | PASS | 5.5 |  |
| retry_twice_then_dismiss | PASS | 4.5 | reason app_missing |
| dialog_missing | PASS | 1.6 | fallback kdialog |
| dialog_crashes | PASS | 1.7 | fallback kdialog |
| no_desktop_tools_at_all | PASS | 1.4 |  |
| after_launcher_and_council_were_killed | PASS | 4.8 | opened after 0.53 s |
| after_only_the_launcher_was_killed | PASS | 6.3 | opened after 0.65 s |
| after_a_launcher_killed_during_setup | PASS | 9.6 |  |
| many_workers_and_helpers | PASS | 4.2 | opened after 0.52 s |
| council_runs_but_never_gets_ready | PASS | 49.1 | tells the user |
| update_restarts_council | PASS | 9.2 | opened after 0.53 s; first launcher ended |
| log_leaves_secrets_out | PASS | 5.8 | reason storage_mount_failure |
| log_leaves_secrets_of_council_out | PASS | 3.8 | reason launch_failed; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| logs_rotate | PASS | 95.6 | 11 files, 16 kB after 25 failures |
| refuses_other_arguments | PASS | 1.2 |  |
| odd_characters_are_never_a_command | PASS | 0.2 | refuses |
