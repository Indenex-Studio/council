# Negative control: the same with T586 b617f56 as pushed, its switch off

Real install.sh (trusting the key of the test run) and Council (debug build). It keeps the 0.1.69 entry, so the checks have to fail.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Real failure window program: yes. Packaging: 6 of 6 scenarios ran, 2 passed. 2 PASS, 4 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| first_install_then_menu_entry | FAIL | 10.2 | **menu entry follows the contract**; **both programs are installed** |
| old_entry_is_replaced_once | FAIL | 13.7 | **menu entry follows the contract**; **both programs are installed** |
| old_program_is_replaced_while_it_is_open | FAIL | 10.5 | **menu entry follows the contract**; **both programs are installed** |
| a_refused_download_changes_nothing | PASS | 14.9 |  |
| launcher_is_put_back_by_installing_again | FAIL | 12.4 | **menu entry follows the contract**; **installed copy is this version**; **both programs are installed** |
| own_menu_entry_is_kept | PASS | 18.6 |  |
