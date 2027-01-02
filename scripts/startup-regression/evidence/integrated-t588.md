# commit 2e7512a2fd6ecef8769e849e11cd365ed63fc0ae, tree ae16e23f9ef9ec6fea9ae9e08b6f321b69076c54

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Real failure window program: yes. Packaging: 7 of 7 scenarios ran, 7 passed. 58 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.1 | opened after 0.58 s |
| cold_after_reboot | PASS | 7.6 | opened after 3.4 s |
| delayed_setup | PASS | 15.1 | opened after 10.83 s |
| setup_marker_missing | PASS | 7.5 | opened after 3.33 s |
| log_rate_limited | PASS | 7.6 | opened after 3.36 s |
| started_by_something_else_during_setup | PASS | 9.2 | opened after 4.82 s |
| default_state_folder | PASS | 1.6 | told after 1.3 s; reason app_check_failed |
| started_by_its_shebang | PASS | 5.0 |  |
| passwd_125_once | PASS | 7.7 | opened after 3.44 s |
| passwd_125_until_the_user_retries | PASS | 14.2 | reason storage_mount_failure; opened 2.1 s after Retry |
| passwd_125_lasting | PASS | 5.8 | told after 5.6 s; reason storage_mount_failure; 3 start attempts |
| app_missing | PASS | 1.5 | told after 1.3 s; reason app_missing |
| podman_missing | PASS | 0.2 | told after 0.1 s; reason podman_missing |
| distrobox_missing | PASS | 0.3 | told after 0.1 s; reason distrobox_missing |
| container_missing | PASS | 0.4 | told after 0.2 s; reason container_missing |
| app_library_missing | PASS | 1.7 | told after 1.5 s; reason app_dependency_missing |
| container_stops_during_setup | PASS | 1.9 | told after 1.8 s; reason container_exited |
| container_unhealthy | PASS | 120.3 | told after 120.1 s; reason container_unhealthy |
| container_cannot_start_programs | PASS | 1.4 | told after 1.2 s; reason app_check_failed |
| container_paused | PASS | 0.3 | told after 0.2 s; reason container_paused |
| setup_never_finishes | PASS | 120.2 | told after 120.1 s; reason container_init_timeout |
| inspect_hangs | PASS | 31.0 | told after 30.8 s; reason podman_unresponsive |
| start_hangs | PASS | 120.3 | told after 120.1 s; reason container_start_timeout |
| start_hangs_and_ignores_sigterm | PASS | 120.3 | told after 120.1 s; reason container_start_timeout |
| exec_hangs | PASS | 120.3 | told after 120.1 s; reason podman_unresponsive |
| logs_hang | PASS | 7.4 | opened after 3.23 s |
| six_launches_cold | PASS | 7.4 |  |
| six_launches_warm | PASS | 4.6 |  |
| six_launches_marker_missing | PASS | 7.5 |  |
| launch_while_open | PASS | 6.7 | opened after 0.46 s; second launch ended |
| parallel_failure_and_retry | PASS | 22.1 | opened 2.1 s after Retry |
| parallel_failure_and_close | PASS | 7.9 | reason storage_mount_failure |
| retry_after_the_app_is_back | PASS | 7.1 | opened 0.4 s after Retry |
| retry_twice_then_dismiss | PASS | 4.4 | told after 1.4 s; told after 1.3 s; told after 1.3 s; reason app_missing; reason app_missing; reason app_missing |
| retry_after_a_timeout_has_its_own_time | PASS | 133.8 | opened 7.4 s after Retry |
| dialog_missing | PASS | 6.9 | fallback kdialog; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| dialog_crashes | PASS | 1.4 | fallback kdialog |
| first_desktop_tools_show_nothing | PASS | 1.5 | fallback xmessage |
| no_desktop_tools_at_all | PASS | 1.4 |  |
| after_launcher_and_council_were_killed | PASS | 5.5 | opened after 0.49 s |
| after_only_the_launcher_was_killed | PASS | 6.1 | opened after 0.48 s |
| after_a_launcher_killed_during_setup | PASS | 10.4 |  |
| after_a_crash_left_its_runtime_files | PASS | 12.7 | opened after 0.48 s |
| many_workers_and_helpers | PASS | 5.3 | opened after 0.53 s; 26 worker processes, 12 worktrees |
| council_runs_but_never_gets_ready | PASS | 49.0 | reason app_not_ready; warns with the dialog |
| update_restarts_council | PASS | 14.1 | opened after 0.49 s; first launcher ended |
| log_leaves_secrets_out | PASS | 5.8 | told after 5.7 s; reason storage_mount_failure |
| log_leaves_secrets_of_council_out | PASS | 7.0 | told after 6.8 s; reason launch_failed; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| logs_rotate | PASS | 172.5 | 10 files, 17 kB after 25 failures |
| refuses_other_arguments | PASS | 1.8 | reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments |
| odd_characters_are_never_a_command | PASS | 0.3 | refuses; reason invalid_arguments |
| first_install_then_menu_entry | PASS | 10.6 |  |
| old_entry_is_replaced_once | PASS | 11.1 |  |
| old_program_is_replaced_while_it_is_open | PASS | 9.4 |  |
| entry_is_regenerated_after_an_update | PASS | 11.6 |  |
| a_refused_download_changes_nothing | PASS | 7.7 |  |
| launcher_is_put_back_by_installing_again | PASS | 10.4 |  |
| own_menu_entry_is_kept | PASS | 12.9 |  |
