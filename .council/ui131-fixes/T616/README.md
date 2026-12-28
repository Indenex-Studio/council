# T616 fixes: previews from Focus, and Escape

Behavior only: no styles, layout or wording in the app change.

| | `fix.patch` | `t769-increment.patch` |
|---|---|---|
| For | T616 by itself | The T769 combined tree, which already has the first version of `fix.patch` |
| Applies to | `6af0af68a24cd7b5e9d93b0c9d98e5892ee1789a` | `afa015e47d5ddbfa2a7ae506106873cc41c8487a` plus `combined.patch` of `611d6c5706faac89a7c3e2c241bf7aaaeb67153e` (tree `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1`) |
| SHA-256 | `5f4d51d32616b2c9a6edf805ba6734784f1b05c99ccf50b4b20974c71f85fadf` | `6b649ecf7cb712510382245168606f92e1d543053b4a22424e17c477a5d1d599` |
| Tree after applying, and tested | `f07ef834ee802dff90c6da9dbbea49718d297f14` | `932a8b2d439bf131414bebeb0ab85f3f29d2531e` |
| Full proof | FAIL, then PASS (see below) | PASS, first run |

Use one or the other, not both. Each was checked on a clean checkout with `git apply --check --index`, then
`git apply --index` and `git write-tree`. This `fix.patch` replaces the one with SHA-256 `a944f1fd…`.

## What the patches do

**R1, T697: a requested preview always shows.** `artifacts.show` counts requests and App leaves Focus on each
one, also for the artifact that is already open. Entering Focus still hides an open preview. This has not
changed since the first version, and its tests still pass in both trees.

**R2: Escape closes only the top layer.** `src/lib/layers.ts` keeps the open layers in order. App closes the newest
and gives the keyboard focus back to what opened it, before Focus or a rail reacts. New in this version:

- **Ctrl+F** no longer opens the chat index behind a full-size image, a native dialog, the quick switcher or a
  rail that covers the chat.
- **A microphone that is still starting** is already a layer. Escape cancels it and stays in Focus. If the
  microphone answers later, it is turned off at once and nothing records.
- **Order:** dictation takes its place when it is asked for, not when the microphone answers. A quick switcher
  opened in between stays on top.
- **The focused control comes first.** Layers now act after it, so one that calls `preventDefault` keeps its
  Escape. Handlers on the window that come after App's still don't see an Escape that a layer used.
- If the microphone can't start, nothing is left behind for Escape to close.

**Kept from T769:** Seats, More and the issue picker as layers, Escape in a seat's account list, and Escape while
composing text. The account lists' own `stopPropagation` is gone, because `leave` in `layers.ts` now does that
job; otherwise dictation could not be cancelled from there. `fix.patch` also ignores Escape while composing.

## Regressions, before and after

Mounted tests of the whole app with a synthetic microphone. "Before" is the same test file on the previous code.

| Tests | Before | After |
|---|---|---|
| `focusLayers.mounted.test.ts` on T616 with the first `fix.patch` | 11 failed, 16 passed | 27 passed |
| `focusLayers.mounted.test.ts` on T769 | 10 failed, 17 passed | 27 passed |
| `ui131/integration.mounted.test.ts` on T769 | 1 failed, 6 passed | 7 passed |

12 tests are new in the first file and 2 in the second. The new ones that already passed before are there to
keep what worked: a refused microphone, dictation in front of Seats, and on T769 a dialog that has the keyboard
focus. On the pinned T616 without any patch, 14 of the first version's 15 tests failed.

**Chromium**, T769 tree with the increment, mock data and a synthetic microphone: a pending start, its late answer,
the switcher order and Ctrl+F behind a real modal dialog behaved as described, with no page errors. The full-size
image was checked only in the mounted tests.

## Intermittent failure in the proof

The first proof of `fix.patch` **failed** in the Rust step. One test failed:
`projects::autopilot_failure_tests::a_worker_that_is_about_to_go_on_gets_no_second_message`
(`autopilot_failure_tests.rs:746`). The same commit passed on the second run. Nothing was changed in between.

- `src-tauri` and `scripts` in the T616 tree are identical to `main` at `afa015e4`, so neither patch causes it.
- Run alone, 8 at a time, it failed 5 of 80 times here. Other branches' reports name the same test.
- The offline step runs this test too, so it can fail there in the same way. The offline step itself passed in all
  my runs. Other branches report an intermittent offline failure; those logs weren't available here, so I can't
  say that it is this test.
- It isn't fixed here, because it is unrelated. Until it is, any proof can fail now and then.

## Not covered

- Ctrl+K can still open the quick switcher behind a full-size image or a native dialog, as before. Only Ctrl+F was asked for.
- Real microphones, real accounts and WebKitGTK key handling were not tested.
- The existing visual approvals are still required for the integrated app.

## Full proof reports

One Claude cloud container, one proof at a time.

### T769 with `t769-increment.patch`

**Council proof: PASS**

Commit `32eff0058a50962fce64d41078879e7db52906d7`, tree `932a8b2d439bf131414bebeb0ab85f3f29d2531e`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 813 tests passed, 0 skipped | 46 s |
| Front-end types | pass: no type errors | 13 s |
| Script tests | pass: 103 tests passed, 0 skipped | 43 s |
| Whole app build | pass: app and front end built | 283 s |
| Rust, coordinator and worker, and device tests | pass: 1203 tests passed, 14 skipped | 326 s |
| Orchestration without the desktop | pass: 1196 tests passed, 11 skipped | 276 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 9 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

### T616 with `fix.patch`, first run

**Council proof: FAIL**

Commit `fd3d3f3ff46f4cc9555906e2d8bebbade0eed567`, tree `f07ef834ee802dff90c6da9dbbea49718d297f14`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 520 tests passed, 0 skipped | 30 s |
| Front-end types | pass: no type errors | 11 s |
| Script tests | pass: 103 tests passed, 0 skipped | 45 s |
| Whole app build | pass: app and front end built | 279 s |
| Rust, coordinator and worker, and device tests | **FAIL**: exit code 101 (log: src-tauri/target/proof/rust.log) | 273 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 277 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

### T616 with `fix.patch`, second run

**Council proof: PASS**

Commit `fd3d3f3ff46f4cc9555906e2d8bebbade0eed567`, tree `f07ef834ee802dff90c6da9dbbea49718d297f14`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

**Run 2 of this commit in this container.** Earlier: FAIL (rust).

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 520 tests passed, 0 skipped | 28 s |
| Front-end types | pass: no type errors | 10 s |
| Script tests | pass: 103 tests passed, 0 skipped | 40 s |
| Whole app build | pass: app and front end built | 16 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 292 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 215 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |
