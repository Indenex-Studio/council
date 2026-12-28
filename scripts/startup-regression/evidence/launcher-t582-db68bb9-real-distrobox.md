# commit db68bb917a531fd66124fa48e63e6752473b5235, tree 9b844b9b746e6d16383b1e7ce522c43eace28168

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Packaging NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.5 | opened after 0.78 s |
| cold_after_reboot | PASS | 7.7 | opened after 3.81 s |
| delayed_setup | PASS | 15.2 | opened after 11.28 s |
| setup_marker_missing | PASS | 7.4 | opened after 3.4 s |
| log_rate_limited | PASS | 7.9 | opened after 3.88 s |
| started_by_something_else_during_setup | PASS | 9.7 | opened after 4.92 s |
| passwd_125_once | PASS | 7.6 | opened after 3.81 s; recovered by itself |
| six_launches_cold | PASS | 7.8 |  |
| launch_while_open | PASS | 6.0 | opened after 0.84 s; second launch ended |
| update_restarts_council | PASS | 10.6 | opened after 0.88 s; first launcher ended |
