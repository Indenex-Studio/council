# The 0.1.69 menu entry

Stand-in control. This says something about the suite, nothing about the launcher.

Limits: open 12 s, fail 12 s. Real distrobox script: yes. Real failure window program: no, so what it says is not judged. Packaging NOT TESTED. 3 PASS, 5 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| already_running | PASS | 4.3 | opened after 0.42 s |
| cold_after_reboot | PASS | 6.3 | opened after 2.61 s |
| delayed_setup | PASS | 13.3 | opened after 9.54 s |
| setup_marker_missing | FAIL | 24.1 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| log_rate_limited | FAIL | 24.1 | opened after None s; **Council opens**; **launcher ends**; **no leftover processes** |
| passwd_125_once | FAIL | 16.1 | opened after None s; **Council opens**; **starts it once more** |
| passwd_125_lasting | FAIL | 0.3 | 1 start attempts; **tells the user** |
| container_missing | FAIL | 0.2 | **tells the user** |
