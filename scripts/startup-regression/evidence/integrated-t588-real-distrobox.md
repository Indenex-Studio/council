# commit 2e7512a2fd6ecef8769e849e11cd365ed63fc0ae, tree ae16e23f9ef9ec6fea9ae9e08b6f321b69076c54

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Real failure window program: yes. Packaging NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 5.2 | opened after 0.71 s |
| cold_after_reboot | PASS | 7.9 | opened after 3.54 s |
| delayed_setup | PASS | 15.3 | opened after 10.92 s |
| setup_marker_missing | PASS | 8.0 | opened after 3.6 s |
| log_rate_limited | PASS | 8.3 | opened after 3.6 s |
| started_by_something_else_during_setup | PASS | 9.4 | opened after 4.97 s |
| passwd_125_once | PASS | 8.3 | opened after 3.62 s |
| six_launches_cold | PASS | 7.9 |  |
| launch_while_open | PASS | 7.2 | opened after 0.77 s; second launch ended |
| update_restarts_council | PASS | 14.7 | opened after 0.72 s; first launcher ended |
