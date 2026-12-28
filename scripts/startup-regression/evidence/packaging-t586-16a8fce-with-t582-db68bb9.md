# Throwaway integration: T586 16a8fce, its switch turned on, T582 db68bb9, stand-in dialog file

Real install.sh and Council (debug build). The integration itself was never committed. Council in the box is the stand-in.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Packaging: 4 of 4 scenarios ran, 4 passed. 4 PASS, 0 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| first_install_then_menu_entry | PASS | 12.4 |  |
| old_entry_is_replaced_once | PASS | 11.3 |  |
| launcher_is_put_back_by_installing_again | PASS | 10.4 |  |
| own_menu_entry_is_kept | PASS | 14.0 |  |
