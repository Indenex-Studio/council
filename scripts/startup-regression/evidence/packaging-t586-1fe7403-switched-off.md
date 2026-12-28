# Negative control: the same with T586 1fe7403 as pushed, its switch off

Real install.sh (trusting the key of the test run) and Council (debug build). It keeps the 0.1.69 entry, so the checks have to fail.

Limits: open 30 s, fail 150 s. Real distrobox script: no. Real failure window program: yes. Packaging: 7 of 7 scenarios ran, 2 passed. 2 PASS, 5 FAIL, 0 UNKNOWN.

| Scenario | Result | Seconds | Notes and failed checks |
|---|---|---|---|
| first_install_then_menu_entry | FAIL | 6.5 | **menu entry follows the contract**; **both programs are installed** |
| old_entry_is_replaced_once | FAIL | 10.6 | **menu entry follows the contract**; **both programs are installed** |
| old_program_is_replaced_while_it_is_open | FAIL | 7.5 | **menu entry follows the contract**; **both programs are installed** |
| entry_is_regenerated_after_an_update | FAIL | 8.2 | **menu entry follows the contract**; **both programs are installed** |
| a_refused_download_changes_nothing | PASS | 10.2 |  |
| launcher_is_put_back_by_installing_again | FAIL | 10.8 | **menu entry follows the contract**; **installed copy is this version**; **both programs are installed** |
| own_menu_entry_is_kept | PASS | 15.9 |  |
