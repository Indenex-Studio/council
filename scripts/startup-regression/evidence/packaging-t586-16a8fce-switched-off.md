# Negative control: the same with T586 16a8fce as pushed, its switch off

Real install.sh and Council (debug build). It keeps the 0.1.69 entry, so the checks have to fail.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Packaging: 4 of 4 scenarios ran, 1 passed. 1 PASS, 3 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| first_install_then_menu_entry | FAIL | 1.6 | **menu entry follows the contract**; **both programs are installed** |
| old_entry_is_replaced_once | FAIL | 3.4 | **menu entry follows the contract**; **both programs are installed** |
| launcher_is_put_back_by_installing_again | FAIL | 3.7 | **menu entry follows the contract**; **installed copy is this version**; **both programs are installed** |
| own_menu_entry_is_kept | PASS | 11.0 |  |
