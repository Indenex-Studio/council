# UI131 combined candidate 2 (T789)

T769's combined candidate plus the T780, T763, T765, T767 and T768 increments, as one patch from `main`. **It applies cleanly and
the full proof passes.** This is integration testing, not an independent review. T769 and the source branches were not changed.

| | |
|---|---|
| Base | `afa015e47d5ddbfa2a7ae506106873cc41c8487a` |
| `combined.patch` SHA-256 | `004f8611256e6cbaeaea16092e8a61a1c10d1e2a7e6177cf4a7d4ce0336f1709` |
| Tree after applying | `20d9d8aded759324139d2f22e07461059c51f025` |
| Exact inputs | `inputs.txt` (commits, paths, patch hashes and the tree after each step) |

## Apply it

```bash
BRANCH=claude/council-t789-ui131-verify-combined-appearance-saves-a
git fetch origin main "$BRANCH"
git show "origin/$BRANCH:.council/ui131-integration-2/combined.patch" > /tmp/combined2.patch
sha256sum /tmp/combined2.patch               # as above
git switch --detach afa015e47d5ddbfa2a7ae506106873cc41c8487a
git apply --index /tmp/combined2.patch
git write-tree                               # must print the tree above
git commit -m "UI131 combined candidate 2"   # the proof needs a commit
python3 scripts/proof.py --setup && python3 scripts/proof.py
```

The commit hash differs each time; the tree is what identifies the result.

## How it was combined

- T769's patch gave its stated tree `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1`. The five increments then applied in the order asked with
  plain `git apply --index`. **There were no conflicts and nothing was edited by hand.**
- Nothing was lost: on the final tree each increment still passes `git apply -R --check`.
- `combined.patch` was applied to a second clean checkout of the base and gave the final tree.
- T765, T767 and T768 were also compared with their own section patches: each increment is exactly the difference between the
  version T769 used and the current one. T763's differs, because it is adapted to T769's own Escape changes (see gap 1).

## Results

All in one cloud container, on tree `20d9d8aded759324139d2f22e07461059c51f025`:

| Check | Result |
|---|---|
| Mounted, Remote-build, preference and worker-status tests (37 files) | 398 of 398 passed |
| Search jumps in Chromium 159, `scripts/search-jump/check.py` | 40 of 40 passed, every measured movement 0 px (`search-jumps.txt`) |
| Rust tests matching `settings` | 42 passed, 1 ignored (needs a copy of installed settings) |
| The 15 `settings_patch` tests, which include the concurrent saves, repeated 100 times | 0 failed runs |
| Full proof | pass, on its only run |

**Council proof: PASS**

Commit `3d404edac055f92a6ad90ad1c6912e7b1d2b2cb4` (local to the container), tree `20d9d8aded759324139d2f22e07461059c51f025`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 839 tests passed, 0 skipped | 42 s |
| Front-end types | pass: no type errors | 14 s |
| Script tests | pass: 103 tests passed, 0 skipped | 40 s |
| Whole app build | pass: app and front end built | 70 s |
| Rust, coordinator and worker, and device tests | pass: 1218 tests passed, 14 skipped | 268 s |
| Orchestration without the desktop | pass: 1211 tests passed, 11 skipped | 263 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

No new tests were written here; these are the tests the inputs bring.

## Blockers and gaps

**No blocker was found in this testing.** T769's blocker 1, appearance changes that couldn't be saved, is closed by T780.

1. **T763's README is out of date.** It gives patch hash `a944f1fd…` and tree `6de377ca…` and a proof of that tree. The `fix.patch` beside it is
   `5f4d51d3…` and gives `f07ef834ee802dff90c6da9dbbea49718d297f14`. It doesn't mention `t769-increment.patch` at all, so that
   increment's hash has no published value to compare with; the one in `inputs.txt` was computed here. The proof above does cover its code.
2. **`docs/ui131-preferences.md` still says that nothing can be saved.** T780's document contradicts it correctly. Not changed here.
3. **Pages opened before this change** can't change approvals or limits until they are reloaded, turning approvals off included. This is
   T780's documented behaviour, worth a reviewer's look.
4. `projects::approve_waiting` doesn't check again between waiting requests whether Everything was turned off. T780 reports that this
   was so before; the code still reads that way.
5. The known intermittent failure in `a_worker_that_is_about_to_go_on_gets_no_second_message`, reported in T768's README, didn't occur.
   Its fix isn't in this candidate, so a later proof can still fail there.
6. T769's gaps 3 to 6 remain: the continuity module isn't connected, Timeline and the shell's Map show the plain list, the Appearance
   footer covers a slider row in low windows, and the browser preview has no Review data.
7. Not tested: real accounts and workers, a running Council Remote server or a phone, and video decoding in WebKitGTK. T769's
   Chromium tour of the sections was not repeated. The combined look still needs the user's sign-off.
