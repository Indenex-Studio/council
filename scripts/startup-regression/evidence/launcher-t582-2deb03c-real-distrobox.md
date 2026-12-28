# commit 2deb03ce702d2f63bd0d257926226a3023321a1e, tree 3cf0ea6e6b4f7de763b1f40366816d27793e67f6

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Real failure window program: no, so what it says is not judged. Packaging NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.9 | opened after 1.05 s |
| cold_after_reboot | PASS | 9.6 | opened after 4.19 s |
| delayed_setup | PASS | 16.0 | opened after 11.58 s |
| setup_marker_missing | PASS | 9.4 | opened after 4.32 s |
| log_rate_limited | PASS | 9.6 | opened after 4.3 s |
| started_by_something_else_during_setup | PASS | 10.1 | opened after 5.44 s |
| passwd_125_once | PASS | 9.8 | opened after 4.45 s |
| six_launches_cold | PASS | 9.7 |  |
| launch_while_open | PASS | 8.1 | opened after 1.09 s; second launch ended |
| update_restarts_council | PASS | 10.3 | opened after 0.99 s; first launcher ended |
