# The 0.1.69 menu entry

Stand-in control. This says something about the suite, nothing about the launcher.

Limits: open 12 s, fail 25 s. Real distrobox script: no. Packaging NOT TESTED. 8 PASS, 39 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 4.6 | opened after 0.42 s |
| cold_after_reboot | PASS | 6.3 | opened after 2.59 s |
| delayed_setup | PASS | 13.3 | opened after 9.56 s |
| setup_marker_missing | FAIL | 24.3 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| log_rate_limited | FAIL | 24.3 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| started_by_something_else_during_setup | FAIL | 4.6 | opened after 0.41 s; **waits for the container's setup** |
| default_state_folder | FAIL | 0.9 | **tells the user** |
| started_by_its_shebang | PASS | 4.6 |  |
| passwd_125_once | FAIL | 37.7 | opened after None s; recovered by itself; **Council opens** |
| passwd_125_lasting | FAIL | 0.6 | 1 start attempts; **tells the user**; **log names the cause** |
| app_missing | FAIL | 0.3 | **tells the user**; **log names the cause** |
| podman_missing | FAIL | 0.1 | **tells the user**; **log names the cause** |
| distrobox_missing | FAIL | 0.1 | **tells the user** |
| container_missing | FAIL | 0.2 | **tells the user**; **log names the cause** |
| app_library_missing | FAIL | 0.3 | **tells the user**; **log names the cause** |
| container_stops_during_setup | FAIL | 1.7 | **tells the user** |
| container_unhealthy | FAIL | 25.1 | **ends in time**; **tells the user**; **Council stays closed** |
| container_cannot_start_programs | FAIL | 0.3 | **tells the user** |
| container_paused | FAIL | 0.3 | **tells the user** |
| setup_never_finishes | FAIL | 35.8 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| inspect_hangs | FAIL | 35.5 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| start_hangs | FAIL | 35.6 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| start_hangs_and_ignores_sigterm | FAIL | 35.6 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| exec_hangs | FAIL | 35.1 | **ends in time**; **tells the user**; **launcher ends**; **no leftover processes** |
| logs_hang | FAIL | 24.7 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| six_launches_cold | FAIL | 4.3 | **one live Council**; **waits for the container's setup**; **closing Council opens no other** |
| six_launches_warm | FAIL | 4.3 | **one live Council** |
| six_launches_marker_missing | FAIL | 26.0 | **one live Council**; **waits for the container's setup**; **launcher ends**; **no leftover processes** |
| launch_while_open | FAIL | 4.3 | opened after 0.18 s; second launch ended; **one start**; **one live Council** |
| parallel_failure_and_retry | FAIL | 77.0 | **Council opens**; **one start** |
| retry_after_the_app_is_back | FAIL | 37.1 | **Council opens**; **tells the user**; **user data unchanged** |
| retry_twice_then_dismiss | FAIL | 0.9 | **tells the user** |
| dialog_missing | FAIL | 1.1 | no fallback; **tells the user without the dialog** |
| dialog_crashes | FAIL | 1.0 | no fallback; **tells the user without the dialog** |
| first_desktop_tools_show_nothing | FAIL | 0.6 | no fallback; **tells the user without the dialog** |
| no_desktop_tools_at_all | PASS | 0.6 |  |
| after_launcher_and_council_were_killed | PASS | 4.3 | opened after 0.22 s |
| after_only_the_launcher_was_killed | FAIL | 5.9 | opened after 0.18 s; **one start**; **one live Council** |
| after_a_launcher_killed_during_setup | FAIL | 5.1 | **waits for the container's setup** |
| many_workers_and_helpers | PASS | 3.9 | opened after 0.18 s |
| council_runs_but_never_gets_ready | FAIL | 26.5 | says nothing; **warns the user visibly** |
| update_restarts_council | FAIL | 8.9 | opened after 0.18 s; first launcher ended; **one start after the update**; **one live Council** |
| log_leaves_secrets_out | FAIL | 0.3 | a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output; **tells the user** |
| log_leaves_secrets_of_council_out | FAIL | 0.3 | a program's own output, with the token in it, passes through the launcher's output; a program's own output, with the key in it, passes through the launcher's output; a program's own output, with the bearer in it, passes through the launcher's output; **tells the user** |
| logs_rotate | FAIL | 5.5 | 0 files, 0 kB after 25 failures; **keeps a log of the newest launch**; **old logs are rotated out**; **the newest log is kept** |
| refuses_other_arguments | PASS | 0.8 |  |
| odd_characters_are_never_a_command | FAIL | 0.3 | refuses; **opens or tells the user**; **no command for a shell to interpret** |
