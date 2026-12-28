# The 0.1.69 menu entry

Stand-in control. This says something about the suite, nothing about the launcher.

Limits: open 12 s, fail 25 s. Real distrobox script: no. Real failure window program: no. Packaging NOT TESTED. 9 PASS, 41 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 4.5 | opened after 0.52 s |
| cold_after_reboot | PASS | 6.3 | opened after 2.56 s |
| delayed_setup | PASS | 13.3 | opened after 9.62 s |
| setup_marker_missing | FAIL | 24.4 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| log_rate_limited | FAIL | 24.4 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| started_by_something_else_during_setup | FAIL | 4.3 | opened after 0.37 s; **waits for the container's setup** |
| default_state_folder | FAIL | 0.8 | **tells the user** |
| started_by_its_shebang | PASS | 4.5 |  |
| passwd_125_once | FAIL | 16.2 | opened after None s; **Council opens**; **starts it once more** |
| passwd_125_until_the_user_retries | FAIL | 80.2 | **tells the user in time**; **tells the user** |
| passwd_125_lasting | FAIL | 0.2 | 1 start attempts; **tells the user**; **log names the cause** |
| app_missing | FAIL | 0.3 | **tells the user**; **log names the cause** |
| podman_missing | FAIL | 0.1 | **tells the user**; **log names the cause** |
| distrobox_missing | FAIL | 0.1 | **tells the user** |
| container_missing | FAIL | 0.2 | **tells the user**; **log names the cause** |
| app_library_missing | FAIL | 0.3 | **tells the user**; **log names the cause** |
| container_stops_during_setup | FAIL | 1.7 | **tells the user** |
| container_unhealthy | FAIL | 25.1 | **tells the user**; **ends in time**; **Council stays closed** |
| container_cannot_start_programs | FAIL | 0.4 | **tells the user** |
| container_paused | FAIL | 0.3 | **tells the user** |
| setup_never_finishes | FAIL | 36.0 | **tells the user**; **ends in time**; **launcher ends**; **no leftover processes** |
| inspect_hangs | FAIL | 36.0 | **tells the user**; **ends in time**; **launcher ends**; **no leftover processes** |
| start_hangs | FAIL | 35.8 | **tells the user**; **ends in time**; **launcher ends**; **no leftover processes** |
| start_hangs_and_ignores_sigterm | FAIL | 35.1 | **tells the user**; **ends in time**; **launcher ends**; **no leftover processes** |
| exec_hangs | FAIL | 35.1 | **tells the user**; **ends in time**; **launcher ends**; **no leftover processes** |
| logs_hang | FAIL | 25.0 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| six_launches_cold | FAIL | 6.3 | **one live Council** |
| six_launches_warm | FAIL | 4.2 | **one live Council** |
| six_launches_marker_missing | FAIL | 38.0 | **waits for the container's setup**; **launcher ends**; **no leftover processes** |
| launch_while_open | FAIL | 5.8 | opened after 0.2 s; second launch ended; **one start**; **one live Council** |
| parallel_failure_and_retry | FAIL | 25.0 | **tells the user** |
| retry_after_the_app_is_back | FAIL | 25.1 | **tells the user**; **user data unchanged** |
| retry_twice_then_dismiss | FAIL | 0.4 | **tells the user** |
| retry_after_a_timeout_has_its_own_time | FAIL | 35.1 | **tells the user**; **launcher ends**; **no leftover processes** |
| dialog_missing | FAIL | 0.3 | no fallback; **tells the user without the dialog**; **the message names this cause** |
| dialog_crashes | FAIL | 0.3 | no fallback; **tells the user without the dialog**; **the message names this cause** |
| first_desktop_tools_show_nothing | FAIL | 0.3 | no fallback; **tells the user without the dialog**; **the message names this cause** |
| no_desktop_tools_at_all | PASS | 0.3 |  |
| after_launcher_and_council_were_killed | PASS | 4.1 | opened after 0.19 s |
| after_only_the_launcher_was_killed | FAIL | 5.9 | opened after 0.19 s; **one start**; **one live Council** |
| after_a_launcher_killed_during_setup | FAIL | 5.0 | **waits for the container's setup** |
| after_a_crash_left_its_runtime_files | PASS | 6.7 | opened after 0.19 s |
| many_workers_and_helpers | PASS | 4.4 | opened after 0.18 s; 26 worker processes, 12 worktrees |
| council_runs_but_never_gets_ready | FAIL | 26.4 | says nothing; **warns the user visibly** |
| update_restarts_council | FAIL | 8.9 | opened after 0.19 s; first launcher ended; **one start after the update**; **one live Council** |
| log_leaves_secrets_out | FAIL | 0.3 | a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output; **tells the user** |
| log_leaves_secrets_of_council_out | FAIL | 0.3 | a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output; **tells the user** |
| logs_rotate | FAIL | 5.5 | 0 files, 0 kB after 25 failures; **keeps a log of the newest launch**; **old logs are rotated out**; **the newest log is kept** |
| refuses_other_arguments | PASS | 0.8 |  |
| odd_characters_are_never_a_command | FAIL | 0.3 | refuses; **opens or tells the user**; **no command for a shell to interpret** |
