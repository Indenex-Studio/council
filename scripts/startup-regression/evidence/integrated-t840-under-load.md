# commit de6acc096f390e3ddf8b6b5877c391a7524637af, tree 47f43e4ca30106a388f12e199f9cff7e7f74688b

Real launcher on a synthetic host.

With 24 busy processes of the same priority beside it, on 4 processors. Load average at the end: 24.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Real failure window program: yes. Packaging: 7 of 7 scenarios ran, 7 passed. 58 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.5 | opened after 0.66 s |
| cold_after_reboot | PASS | 8.0 | opened after 3.59 s |
| delayed_setup | PASS | 15.3 | opened after 10.95 s |
| setup_marker_missing | PASS | 8.1 | opened after 3.61 s |
| log_rate_limited | PASS | 8.0 | opened after 3.5 s |
| started_by_something_else_during_setup | PASS | 10.1 | opened after 5.06 s |
| default_state_folder | PASS | 2.4 | told after 1.3 s; reason app_check_failed |
| started_by_its_shebang | PASS | 5.8 |  |
| passwd_125_once | PASS | 8.1 | opened after 3.66 s |
| passwd_125_until_the_user_retries | PASS | 15.0 | reason storage_mount_failure; opened 2.5 s after Retry |
| passwd_125_lasting | PASS | 6.2 | told after 5.9 s; reason storage_mount_failure; 3 start attempts |
| app_missing | PASS | 2.3 | told after 1.5 s; reason app_missing |
| podman_missing | PASS | 0.5 | told after 0.2 s; reason podman_missing |
| distrobox_missing | PASS | 0.8 | told after 0.2 s; reason distrobox_missing |
| container_missing | PASS | 0.6 | told after 0.3 s; reason container_missing |
| app_library_missing | PASS | 2.8 | told after 1.8 s; reason app_dependency_missing |
| container_stops_during_setup | PASS | 2.4 | told after 1.9 s; reason container_exited |
| container_unhealthy | PASS | 120.9 | told after 120.1 s; reason container_unhealthy |
| container_cannot_start_programs | PASS | 2.0 | told after 1.4 s; reason app_check_failed |
| container_paused | PASS | 0.5 | told after 0.2 s; reason container_paused |
| setup_never_finishes | PASS | 120.5 | told after 120.1 s; reason container_init_timeout |
| inspect_hangs | PASS | 31.1 | told after 30.8 s; reason podman_unresponsive |
| start_hangs | PASS | 120.4 | told after 120.1 s; reason container_start_timeout |
| start_hangs_and_ignores_sigterm | PASS | 120.5 | told after 120.2 s; reason container_start_timeout |
| exec_hangs | PASS | 121.2 | told after 120.2 s; reason podman_unresponsive |
| logs_hang | PASS | 7.6 | opened after 3.31 s |
| six_launches_cold | PASS | 7.8 |  |
| six_launches_warm | PASS | 5.5 |  |
| six_launches_marker_missing | PASS | 7.9 |  |
| launch_while_open | PASS | 5.4 | opened after 0.66 s; second launch ended |
| parallel_failure_and_retry | PASS | 22.6 | opened 2.2 s after Retry |
| parallel_failure_and_close | PASS | 8.2 | reason storage_mount_failure |
| retry_after_the_app_is_back | PASS | 7.7 | opened 0.6 s after Retry |
| retry_twice_then_dismiss | PASS | 5.2 | told after 1.4 s; told after 1.5 s; told after 1.4 s; reason app_missing; reason app_missing; reason app_missing |
| retry_after_a_timeout_has_its_own_time | PASS | 134.2 | opened 7.6 s after Retry |
| dialog_missing | PASS | 7.1 | fallback kdialog; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| dialog_crashes | PASS | 2.0 | fallback kdialog |
| first_desktop_tools_show_nothing | PASS | 2.0 | fallback xmessage |
| no_desktop_tools_at_all | PASS | 2.0 |  |
| after_launcher_and_council_were_killed | PASS | 6.5 | opened after 0.63 s |
| after_only_the_launcher_was_killed | PASS | 5.0 | opened after 0.74 s |
| after_a_launcher_killed_during_setup | PASS | 22.8 |  |
| after_a_crash_left_its_runtime_files | PASS | 13.6 | opened after 0.65 s |
| many_workers_and_helpers | PASS | 5.4 | opened after 0.56 s; 26 worker processes, 12 worktrees |
| council_runs_but_never_gets_ready | PASS | 49.6 | reason app_not_ready; warns with the dialog |
| update_restarts_council | PASS | 13.9 | opened after 0.64 s; first launcher ended |
| log_leaves_secrets_out | PASS | 6.2 | told after 5.8 s; reason storage_mount_failure |
| log_leaves_secrets_of_council_out | PASS | 7.7 | told after 7.0 s; reason launch_failed; a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output |
| logs_rotate | PASS | 178.3 | 10 files, 17 kB after 25 failures |
| refuses_other_arguments | PASS | 2.9 | reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments; reason invalid_arguments |
| odd_characters_are_never_a_command | PASS | 0.7 | refuses; reason invalid_arguments |
| first_install_then_menu_entry | PASS | 31.7 |  |
| old_entry_is_replaced_once | PASS | 49.4 |  |
| old_program_is_replaced_while_it_is_open | PASS | 31.2 |  |
| entry_is_regenerated_after_an_update | PASS | 24.0 |  |
| a_refused_download_changes_nothing | PASS | 25.9 |  |
| launcher_is_put_back_by_installing_again | PASS | 44.6 |  |
| own_menu_entry_is_kept | PASS | 85.7 |  |
