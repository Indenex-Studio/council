# commit 6717e30216b505ee8e1712cb51a920226ba2d8c0, tree bf487a05f55cc4d660623e44ea0a5e6d4d971cf3

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Packaging NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.6 | opened after 0.87 s |
| cold_after_reboot | PASS | 8.6 | opened after 3.88 s |
| delayed_setup | PASS | 15.6 | opened after 11.24 s |
| setup_marker_missing | PASS | 8.6 | opened after 3.88 s |
| log_rate_limited | PASS | 8.4 | opened after 3.81 s |
| started_by_something_else_during_setup | PASS | 9.8 | opened after 5.16 s |
| passwd_125_once | PASS | 8.4 | opened after 3.85 s; recovered by itself |
| six_launches_cold | PASS | 8.8 |  |
| launch_while_open | PASS | 5.6 | opened after 0.85 s; second launch ended |
| update_restarts_council | PASS | 10.1 | opened after 0.76 s; first launcher ended |
