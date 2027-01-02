# Gaps that reviews found, before and after

## R1 to R3

Negative controls: every line is a program that was broken on purpose. The same files were run with the suite as it was in
`69afaec` ("before") and as it was in `19483dd` ("after"). 45 runs that passed before fail now, each on the check that is meant for it.

- R1: the real T582 `38bd5bb` with the real T585 `b8a9263`, whose text was replaced. For the log: the reference
  launcher, whose log says only "Council did not open", with a T585 window that names the cause but doesn't read that log.
- R2 and R3: the reference launcher with a fault, and the stand-in for the window.

"One window after the other" is a launcher that lets waiting clicks go on when the window is closed. It still passes
`parallel_failure_and_retry`, and should: there Retry opens Council, so the waiting clicks have nothing left to report. The new
`parallel_failure_and_close` is the scenario that catches it.

| Fault | Scenario | Before | After |
|---|---|---|---|
| R1 diagnostics that fit any failure | app_library_missing | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | app_missing | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | container_cannot_start_programs | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | container_missing | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | container_paused | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | container_stops_during_setup | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | container_unhealthy | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | exec_hangs | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | inspect_hangs | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | log_leaves_secrets_of_council_out | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | passwd_125_lasting | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | podman_missing | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | setup_never_finishes | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | start_hangs | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics that fit any failure | start_hangs_and_ignores_sigterm | PASS | FAIL: its diagnostics are about this cause |
| R1 diagnostics without rows | app_library_missing | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | app_missing | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | container_cannot_start_programs | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | container_missing | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | container_paused | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | container_stops_during_setup | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | container_unhealthy | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | exec_hangs | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | inspect_hangs | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | log_leaves_secrets_of_council_out | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | passwd_125_lasting | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | podman_missing | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | setup_never_finishes | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | start_hangs | PASS | FAIL: the window shows its diagnostics |
| R1 diagnostics without rows | start_hangs_and_ignores_sigterm | PASS | FAIL: the window shows its diagnostics |
| R1 log that fits any failure | app_library_missing | FAIL: log names the cause | FAIL: log names the cause |
| R1 log that fits any failure | app_missing | FAIL: log names the cause | FAIL: log names the cause |
| R1 log that fits any failure | container_cannot_start_programs | PASS | FAIL: log names the cause |
| R1 log that fits any failure | container_missing | FAIL: log names the cause | FAIL: log names the cause |
| R1 log that fits any failure | container_paused | PASS | FAIL: log names the cause |
| R1 log that fits any failure | container_stops_during_setup | PASS | FAIL: log names the cause |
| R1 log that fits any failure | container_unhealthy | PASS | FAIL: log names the cause |
| R1 log that fits any failure | exec_hangs | PASS | FAIL: log names the cause |
| R1 log that fits any failure | inspect_hangs | PASS | FAIL: log names the cause |
| R1 log that fits any failure | log_leaves_secrets_of_council_out | PASS | FAIL: log names the cause |
| R1 log that fits any failure | passwd_125_lasting | FAIL: log names the cause | FAIL: its diagnostics are about this cause, log names the cause |
| R1 log that fits any failure | podman_missing | FAIL: log names the cause | FAIL: log names the cause |
| R1 log that fits any failure | setup_never_finishes | PASS | FAIL: log names the cause |
| R1 log that fits any failure | start_hangs | PASS | FAIL: log names the cause |
| R1 log that fits any failure | start_hangs_and_ignores_sigterm | PASS | FAIL: log names the cause |
| R1 message that fits any failure | app_library_missing | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | app_missing | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | container_cannot_start_programs | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | container_missing | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | container_paused | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | container_stops_during_setup | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | container_unhealthy | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | exec_hangs | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | inspect_hangs | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | log_leaves_secrets_of_council_out | PASS | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | passwd_125_lasting | PASS | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | podman_missing | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | setup_never_finishes | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | start_hangs | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R1 message that fits any failure | start_hangs_and_ignores_sigterm | FAIL: the words on the screen name this cause | FAIL: the words on the screen name this cause |
| R2 a window for every click | parallel_failure_and_close | scenario is new | FAIL: one failure window |
| R2 a window for every click | parallel_failure_and_retry | FAIL: one failure window | FAIL: one failure window |
| R2 one window after the other | parallel_failure_and_close | scenario is new | FAIL: one failure window |
| R2 one window after the other | parallel_failure_and_retry | PASS | PASS |
| R3 a window although Council opened | after_a_launcher_killed_during_setup | PASS | FAIL: no needless dialog |
| R3 a window although Council opened | started_by_its_shebang | PASS | FAIL: no needless dialog |
| R3 a window although it did without distrobox | distrobox_missing | PASS | FAIL: no needless dialog |

## Later: the log, arguments and leftovers

The reference launcher with a fault, run with the suite as it was in `f56bb9f` ("before") and as it was in `3bf988e` ("after"). 14 runs
that passed before fail now.

| Fault | Scenario | Before | After |
|---|---|---|---|
| no log without the window | dialog_missing | PASS | FAIL: the log can be read |
| no log without the window | dialog_crashes | PASS | FAIL: the log can be read |
| no log without the window | no_desktop_tools_at_all | PASS | FAIL: the log can be read |
| a log that the user can't read | dialog_missing | PASS | FAIL: the log can be read |
| a log that the user can't read | dialog_crashes | PASS | FAIL: the log can be read |
| doesn't say where the log is | dialog_missing | PASS | FAIL: says where the log is |
| doesn't say where the log is | no_desktop_tools_at_all | PASS | FAIL: says where the log is |
| secrets in the log without the window | dialog_missing | PASS | FAIL: no secrets in diagnostics |
| an argument for Council | already_running | PASS | FAIL: Council gets no arguments |
| an argument for Council | cold_after_reboot | PASS | FAIL: Council gets no arguments |
| an argument for Council | update_restarts_council | PASS | FAIL: Council gets no arguments |
| leaves a runtime file | cold_after_reboot | PASS | FAIL: no runtime files left |
| a killed launcher leaves a runtime file | after_a_launcher_killed_during_setup | PASS | FAIL: no runtime files left |
| leaves half a log | cold_after_reboot | PASS | FAIL: no half-written files left |

## T806, F1: what may stay in the log folder

The same with the suite as it was in `3bf988e` ("before") and with this one ("after"). 7 of these 8 passed before. "When killed" removes the
file after setup, so an ordinary launch leaves nothing and passes, and only the killed launcher leaves it.

| Fault | Scenario | Before | After |
|---|---|---|---|
| leaves launcher.log.tmp.PID after a launch | cold_after_reboot | PASS | FAIL: only finished logs left |
| leaves launcher.log.tmp-123 after a launch | cold_after_reboot | PASS | FAIL: only finished logs left |
| leaves launcher.log.partial after a launch | cold_after_reboot | PASS | FAIL: only finished logs left |
| leaves launcher.log.PID after a launch | cold_after_reboot | PASS | FAIL: only finished logs left |
| leaves .launcher.log.tmp after a launch | cold_after_reboot | FAIL: no half-written files left | FAIL: only finished logs left |
| leaves launcher.log.tmp.PID when killed | after_a_launcher_killed_during_setup | PASS | FAIL: only finished logs left |
| leaves launcher.log.partial-PID when killed | after_a_launcher_killed_during_setup | PASS | FAIL: only finished logs left |
| leaves launcher.log.PID when killed | after_a_launcher_killed_during_setup | PASS | FAIL: only finished logs left |
