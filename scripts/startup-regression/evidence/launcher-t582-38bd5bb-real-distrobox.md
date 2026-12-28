# commit 38bd5bb8b4929aeb2afbc8899ddc3464286ba0a7, tree ffbebc6edef63fc2d976414272538acb5ef7da19

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Real failure window program: no, so what it says is not judged. Packaging NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.3 | opened after 0.8 s |
| cold_after_reboot | PASS | 7.9 | opened after 3.53 s |
| delayed_setup | PASS | 15.4 | opened after 11.02 s |
| setup_marker_missing | PASS | 8.0 | opened after 3.56 s |
| log_rate_limited | PASS | 7.8 | opened after 3.46 s |
| started_by_something_else_during_setup | PASS | 9.2 | opened after 4.9 s |
| passwd_125_once | PASS | 8.0 | opened after 3.59 s |
| six_launches_cold | PASS | 8.0 |  |
| launch_while_open | PASS | 7.0 | opened after 0.58 s; second launch ended |
| update_restarts_council | PASS | 9.3 | opened after 0.58 s; first launcher ended |
