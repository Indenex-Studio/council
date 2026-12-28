# The 0.1.69 menu entry

Stand-in control. This says something about the suite, nothing about the launcher.

Limits: open 12 s, fail 12 s. Real distrobox script: yes. Packaging NOT TESTED. 3 PASS, 5 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 4.7 | opened after 0.43 s |
| cold_after_reboot | PASS | 6.2 | opened after 2.59 s |
| delayed_setup | PASS | 13.3 | opened after 9.69 s |
| setup_marker_missing | FAIL | 24.2 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| log_rate_limited | FAIL | 24.2 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| passwd_125_once | FAIL | 24.1 | opened after None s; recovered by itself; **Council opens** |
| passwd_125_lasting | FAIL | 0.8 | 1 start attempts; **tells the user**; **log names the cause** |
| container_missing | FAIL | 0.6 | **tells the user**; **log names the cause** |
