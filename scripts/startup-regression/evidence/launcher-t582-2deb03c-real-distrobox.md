# commit 2deb03ce702d2f63bd0d257926226a3023321a1e, tree 3cf0ea6e6b4f7de763b1f40366816d27793e67f6

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Real failure window program: no, so what it says is not judged. Packaging NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.5 | opened after 0.87 s |
| cold_after_reboot | PASS | 7.9 | opened after 3.66 s |
| delayed_setup | PASS | 15.7 | opened after 11.36 s |
| setup_marker_missing | PASS | 8.1 | opened after 3.77 s |
| log_rate_limited | PASS | 8.0 | opened after 3.72 s |
| started_by_something_else_during_setup | PASS | 9.3 | opened after 5.06 s |
| passwd_125_once | PASS | 7.9 | opened after 3.59 s |
| six_launches_cold | PASS | 7.8 |  |
| launch_while_open | PASS | 7.0 | opened after 0.63 s; second launch ended |
| update_restarts_council | PASS | 14.4 | opened after 0.58 s; first launcher ended |
