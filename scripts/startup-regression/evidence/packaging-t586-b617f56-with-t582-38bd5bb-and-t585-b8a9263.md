# Throwaway integration: T586 b617f56, its switch turned on, T582 38bd5bb, T585 b8a9263

Real install.sh (trusting the key of the test run) and Council (debug build). The integration itself was never committed. The Council that opens in the box, old or new, is the stand-in.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Real failure window program: no. Packaging: 6 of 6 scenarios ran, 6 passed. 6 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| first_install_then_menu_entry | PASS | 17.1 |  |
| old_entry_is_replaced_once | PASS | 18.4 |  |
| old_program_is_replaced_while_it_is_open | PASS | 14.5 |  |
| a_refused_download_changes_nothing | PASS | 13.3 |  |
| launcher_is_put_back_by_installing_again | PASS | 18.6 |  |
| own_menu_entry_is_kept | PASS | 20.1 |  |
