# commit 2deb03ce702d2f63bd0d257926226a3023321a1e, tree 3cf0ea6e6b4f7de763b1f40366816d27793e67f6

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Real failure window program: no, so what it says is not judged. Packaging NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.2 | opened after 0.7 s |
| cold_after_reboot | PASS | 7.8 | opened after 3.41 s |
| delayed_setup | PASS | 15.2 | opened after 10.93 s |
| setup_marker_missing | PASS | 8.0 | opened after 3.47 s |
| log_rate_limited | PASS | 7.8 | opened after 3.41 s |
| started_by_something_else_during_setup | PASS | 9.1 | opened after 4.79 s |
| passwd_125_once | PASS | 7.7 | opened after 3.47 s |
| six_launches_cold | PASS | 7.6 |  |
| launch_while_open | PASS | 6.9 | opened after 0.58 s; second launch ended |
| update_restarts_council | PASS | 14.1 | opened after 0.52 s; first launcher ended |
