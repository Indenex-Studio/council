# commit 6f07951049acadfc40cdeae906a98767a5efc32b, tree 84bbc2344202f7935ea0dc548798ed7c0bcc21d9

Real launcher on a synthetic host.

Limits: open 30 s, fail 150 s. Real distrobox script: yes. Packaging: NOT TESTED. 10 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 4.9 | opened after 0.77 s |
| cold_after_reboot | PASS | 7.4 | opened after 3.67 s |
| delayed_setup | PASS | 14.9 | opened after 11.18 s |
| setup_marker_missing | PASS | 7.5 | opened after 3.8 s |
| log_rate_limited | PASS | 7.5 | opened after 3.73 s |
| started_by_something_else_during_setup | PASS | 9.1 | opened after 5.15 s |
| passwd_125_once | PASS | 7.8 | opened after 3.85 s; recovered by itself |
| six_launches_cold | PASS | 7.5 |  |
| launch_while_open | PASS | 5.4 | opened after 0.66 s; second launch ended |
| update_restarts_council | PASS | 10.0 | opened after 0.71 s; first launcher ended |
