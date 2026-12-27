# Negative control: the same with T586 16a8fce as pushed, its switch off

Real install.sh and Council (debug build). It keeps the 0.1.69 entry, so the checks have to fail.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Packaging: tested. 1 PASS, 3 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| first_install_then_menu_entry | FAIL | 2.6 | **menu entry follows the contract**; **both programs are installed**; **menu entry starts the launcher**; **guard was active** |
| old_entry_is_replaced_once | FAIL | 4.1 | **menu entry follows the contract**; **both programs are installed**; **menu entry starts the launcher**; **guard was active** |
| launcher_is_put_back_by_installing_again | FAIL | 4.6 | **menu entry follows the contract**; **installed copy is this version**; **both programs are installed**; **menu entry starts the launcher**; **guard was active** |
| own_menu_entry_is_kept | PASS | 12.2 |  |
