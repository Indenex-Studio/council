# T618 fixes: search results and chat scrolling

Two patches. Use one of them, depending on the tree you have.

| | `fix.patch` | `t769-tests.patch` |
|---|---|---|
| For | T618 alone | The combined T769 candidate, which already has the first version of `fix.patch` |
| Holds | The code and all new tests | Tests only: the three files in `scripts/search-jump/` |
| Base | commit `4fceddfb7ff45c1c6646e893036a93c74585268b` | tree `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1` |
| SHA-256 | `1ea81bd866dbe39d481734d9bec29beb36486db0da3187b117340cfb2b291af8` | `42ebf2c856d47a8e5a1d65036ed44eb6ca3ae8b044dd6ab57b630ff3e8c4e169` |
| Tree after applying | `5ad92ab19ca57d3aef49b8ba48e2facdc14d42ed` | `fff518af39976286a9ce009b83a78a749dae902c` |

`git apply --check` passes for each on a clean checkout of its base, and applying it gives exactly that tree.

## Correction after T777

The first version of the Chromium check called its two message cases replies, but both targets were the user's own
messages. The user and notice cases stay. New are a coordinator's reply that is already loaded and one in older history.
Each case now also fails if the search result or the message it lands on has another role, or if the target's history
was loaded or not loaded against expectation. Labelling a user message as a reply, and an unloaded one as loaded, made
those cases fail as intended. The app code in `fix.patch` is unchanged from the first version.

## What changed

**R1, the shell scrolled on a search jump** (`src/views/ProjectTimeline.svelte`)

- The hidden "Save to Knowledge" and "Park" labels were positioned against `.centre`, so they stretched it by
  up to 52,206 px in the test. `.scroll` is now `position: relative` and contains them.
- `scrollIntoView` then scrolled `.centre` too. Jumps now scroll only the notice list and the conversation,
  to the same place as before, scroll padding included.

**R2, notices displaced replies in search** (`src/lib/ChatIndex.svelte`)

- The newest 200 matching user and assistant messages are always listed. Matching worker notices have their own
  limit of 200, so a broad search can now list up to 400 lines. They stay in one list, newest first.
- Notices are still found by branch, commit and thread number, also when they are older than those 200.

Escape handling is untouched.

## Tests in the patch

- `scripts/search-jump/`: the whole app in real Chromium at 320, 390, 1100 and 1440 px (800 px high), with and
  without the update banner. It jumps to a notice, and to a user message and a coordinator's reply, each both loaded and
  in unloaded history, and measures every frame. Run `python3 scripts/search-jump/check.py` (under a minute). `proof.py` doesn't run it, like the other
  Chromium checks.
- `src/lib/projectChat.mounted.test.ts`: a new test with 230 notices and 205 older replies matching the same
  words. The existing notice jump test expected `scrollIntoView`; it now checks that only the notice list and the
  conversation scroll.

## Results

The corrected check also passes 40 of 40 on the combined tree `fff518af39976286a9ce009b83a78a749dae902c`.

| Check | Base with the new tests | Patched |
|---|---|---|
| Search jumps, Chromium 159 | 0 of 40 pass | 40 of 40 pass |
| Of these, coordinator replies | 0 of 16 | 16 of 16 |
| `.centre` scrollTop, worst | 149 px (320 px, banner) | 0 |
| Header and composer movement, worst | 149 px | 0 |
| `.centre` hidden overflow, worst | 52,206 px | 0 |
| `projectChat.mounted.test.ts` | 2 fail (the two above), 16 pass | 18 pass |
| `scripts/arrival/check.py` | 6 of 6 pass | 6 of 6 pass |
| `scripts/chat-layout.py` | fails | fails the same way |

At 1440 px without a banner the base didn't scroll the shell. Those five cases fail there on the hidden overflow alone.

The arrival, `chat-layout.py` and screenshot comparisons are from the first version. Its app code is the same.

- **`chat-layout.py` already fails on the base**, at "Missing or duplicated reviewer". With that part left out, the
  later measurements match on both trees until both stop at "Expected one copy of r1-reply-0!". Not fixed here.
- The arrival check ran from a copy with Chromium's sandbox off, because it can't start as root in this container.
- **Looks:** 24 before and after screenshots (same widths, with and without banner). The chat at rest and with the
  menu open are identical in all 16. With search open, 1 of 8 was identical. Six differ by 1 of 255 color levels,
  and 320 px with the banner by up to 11 of 255 around the composer. Visual approval of the integrated app is still needed.

## Full proof

`python3 scripts/proof.py --base afa015e47d5ddbfa2a7ae506106873cc41c8487a`, in one cloud container, on corrected T618. The
isolated copy had no `origin`, so `main` was named by commit. This commit passed on its first run. The full proof was not
run on the corrected combined tree, whose only change is the browser check, which the proof doesn't run. Report:

**Council proof: PASS**

Commit `e9b3122fe0c17e5d7fdab314018ccb25062f4d0b`, tree `5ad92ab19ca57d3aef49b8ba48e2facdc14d42ed`, on top of afa015e47d5ddbfa2a7ae506106873cc41c8487a `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 508 tests passed, 0 skipped | 18 s |
| Front-end types | pass: no type errors | 7 s |
| Script tests | pass: 103 tests passed, 0 skipped | 47 s |
| Whole app build | pass: app and front end built | 55 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 239 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 199 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 8 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 40 s |

## The intermittent failure T777 saw

The coordinator reports that T777's proof failed once in "Orchestration without the desktop", at
`src-tauri/src/projects/autopilot_failure_tests.rs:746`, and that the test passed on its own. T777 pushed no report, so
this is the coordinator's account and was not checked against its log.

- Line 746 is in `a_worker_that_is_about_to_go_on_gets_no_second_message`. Neither patch changes any Rust.
- In this container it passed in both proof stages that run it, and 5 of 5 times on its own on tree
  `5ad92ab19ca57d3aef49b8ba48e2facdc14d42ed`:
  `cargo test --lib a_worker_that_is_about_to_go_on_gets_no_second_message`
- `docs/reconnect-race.md` on `claude/council-t614-ui-131-08-production-performance-and-reg` describes the cause as a race
  that is also in `main`, seen in 39 of 400 runs under load, with a fix waiting for its own pull request. Until that lands,
  a proof of any change can fail there. Passes on its own don't show that the race is gone.
