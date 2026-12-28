# The 0.1.69 menu entry

Stand-in control. This says something about the suite, nothing about the launcher.

Limits: open 12 s, fail 25 s. Real distrobox script: no. Packaging NOT TESTED. 8 PASS, 37 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.0 | opened after 0.33 s |
| cold_after_reboot | PASS | 6.4 | opened after 2.73 s |
| delayed_setup | PASS | 13.4 | opened after 9.73 s |
| setup_marker_missing | FAIL | 24.2 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| log_rate_limited | FAIL | 24.2 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| started_by_something_else_during_setup | FAIL | 5.2 | opened after 0.37 s; **waits for the container's setup** |
| default_state_folder | FAIL | 1.2 | **tells the user** |
| started_by_its_shebang | PASS | 5.2 |  |
| passwd_125_once | FAIL | 37.6 | opened after None s; recovered by itself; **Council opens** |
| passwd_125_lasting | FAIL | 0.9 | 1 start attempts; **tells the user**; **log names the cause** |
| app_missing | FAIL | 0.5 | **tells the user**; **log names the cause** |
| podman_missing | FAIL | 0.2 | **tells the user**; **log names the cause** |
| distrobox_missing | FAIL | 0.2 | **tells the user** |
| container_missing | FAIL | 0.2 | **tells the user**; **log names the cause** |
| app_library_missing | FAIL | 0.3 | **tells the user**; **log names the cause** |
| container_stops_during_setup | FAIL | 1.6 | **tells the user** |
| container_unhealthy | FAIL | 0.3 | **tells the user** |
| container_paused | FAIL | 0.2 | **tells the user** |
| setup_never_finishes | FAIL | 35.3 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| inspect_hangs | FAIL | 35.1 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| start_hangs | FAIL | 35.1 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| start_hangs_and_ignores_sigterm | FAIL | 35.1 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| exec_hangs | FAIL | 35.2 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| logs_hang | FAIL | 24.1 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| six_launches_cold | FAIL | 3.9 | **one live Council**; **waits for the container's setup** |
| six_launches_warm | FAIL | 4.2 | **one live Council** |
| six_launches_marker_missing | FAIL | 31.9 | **one live Council**; **waits for the container's setup**; **launcher ends**; **no leftover processes** |
| launch_while_open | FAIL | 4.3 | opened after 0.18 s; second launch ended; **one start**; **one live Council** |
| parallel_failure_and_retry | FAIL | 77.0 | **Council opens**; **one start** |
| retry_after_the_app_is_back | FAIL | 37.1 | **Council opens**; **tells the user**; **user data unchanged** |
| retry_twice_then_dismiss | FAIL | 0.3 | **tells the user** |
| dialog_missing | FAIL | 0.3 | no fallback; **tells the user without the dialog** |
| dialog_crashes | FAIL | 0.3 | no fallback; **tells the user without the dialog** |
| no_desktop_tools_at_all | PASS | 0.3 |  |
| after_launcher_and_council_were_killed | PASS | 4.6 | opened after 0.17 s |
| after_only_the_launcher_was_killed | FAIL | 5.9 | opened after 0.17 s; **one start**; **one live Council** |
| after_a_launcher_killed_during_setup | FAIL | 5.0 | **waits for the container's setup** |
| many_workers_and_helpers | PASS | 3.9 | opened after 0.17 s |
| council_runs_but_never_gets_ready | FAIL | 26.4 | says nothing; **warns the user visibly** |
| update_restarts_council | FAIL | 8.9 | opened after 0.17 s; first launcher ended; **one start after the update**; **one live Council** |
| log_leaves_secrets_out | FAIL | 0.2 | a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output; **tells the user** |
| log_leaves_secrets_of_council_out | FAIL | 0.3 | a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output; **tells the user** |
| logs_rotate | FAIL | 5.4 | 0 files, 0 kB after 25 failures; **keeps a log of the newest launch**; **old logs are rotated out**; **the newest log is kept** |
| refuses_other_arguments | PASS | 0.6 |  |
| odd_characters_are_never_a_command | FAIL | 0.3 | refuses; **opens or tells the user**; **no command for a shell to interpret** |
