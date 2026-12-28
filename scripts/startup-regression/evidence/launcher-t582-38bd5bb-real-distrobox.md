# commit 38bd5bb8b4929aeb2afbc8899ddc3464286ba0a7, tree ffbebc6edef63fc2d976414272538acb5ef7da19

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Real failure window program: no. Packaging NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.8 | opened after 1.06 s |
| cold_after_reboot | PASS | 9.5 | opened after 4.51 s |
| delayed_setup | PASS | 16.0 | opened after 11.61 s |
| setup_marker_missing | PASS | 8.5 | opened after 4.07 s |
| log_rate_limited | PASS | 9.5 | opened after 4.43 s |
| started_by_something_else_during_setup | PASS | 9.9 | opened after 5.2 s |
| passwd_125_once | PASS | 8.7 | opened after 4.4 s |
| six_launches_cold | PASS | 8.8 |  |
| launch_while_open | PASS | 8.0 | opened after 1.04 s; second launch ended |
| update_restarts_council | PASS | 10.2 | opened after 0.95 s; first launcher ended |
