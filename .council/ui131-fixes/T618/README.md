# T618 fixes: search results and chat scrolling

Two patches. Use one of them, depending on the tree you have.

| | `fix.patch` | `t769-tests.patch` |
|---|---|---|
| For | T618 alone | The combined T769 candidate, which already has the first version of `fix.patch` |
| Holds | The code and all new tests | Tests only: the three files in `scripts/search-jump/` |
| Base | commit `4fceddfb7ff45c1c6646e893036a93c74585268b` | tree `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1` |
| SHA-256 | `aa002d818a62f2ed6df6d0bcd8919ba94a4babd4c7a741fd92602e4c99d39474` | `0d520a8238547673df642df025b00408a42bfefb6a3e342a5f23f93558b28426` |
| Tree after applying | `6a127ba65ca0e7f1dd5edaa21f08430791d4b566` | `a86aa57a78e2bcf2cc79797884d6996327b90382` |

`git apply --check` passes for each on a clean checkout of its base, and applying it gives exactly that tree.

## Correction after T777

The first version of the Chromium check called its two message cases replies, but both targets were the user's own
messages. The user and notice cases stay. New are a coordinator's reply that is already loaded and one in older history.
Each case now also fails if the search result or the message it lands on has another role, or if the target's history
was loaded or not loaded against expectation. Labelling a user message as a reply, and an unloaded one as loaded, made
those cases fail as intended. The app code in `fix.patch` is unchanged from the first version.

## Correction after the review of `91c6b753`

The check looked for the target's highlight only after 30 still frames. The highlight lasts 2.2 s, so on a loaded computer
it could be gone although the jump was right. It is now recorded when it is set, during the jump, and must be on the target
alone. Where the message ends up, its role and the layout are checked separately, after the scrolling has stopped.

| Search jumps passed | Before this correction | After |
|---|---|---|
| Slow frames (each wait at least 85 ms, so 30 outlast the highlight) | 0 of 40 | 40 of 40 |
| 8 busy processes on 4 cores, T618 and combined tree at the same time | not run | 40 of 40 on each |
| Highlight removed from the app on purpose | not run | 0 of 40, as intended |

Only `scripts/search-jump/fixture.js` changed.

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

The corrected check also passes 40 of 40 on the combined tree `a86aa57a78e2bcf2cc79797884d6996327b90382`.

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
isolated copy had no `origin`, so `main` was named by commit. The full proof was not run on the corrected combined tree,
whose only change is the browser check, which the proof doesn't run.

**This commit failed its first run and passed its second**, with nothing changed in between. The first failed only in
"Orchestration without the desktop" (1189 passed, 1 failed), on the race described below. The report of the second:

**Council proof: PASS**

Commit `75ca5cd194b497742071bba604cee97d736ce369`, tree `6a127ba65ca0e7f1dd5edaa21f08430791d4b566`, on top of afa015e47d5ddbfa2a7ae506106873cc41c8487a `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

**Run 2 of this commit in this container.** Earlier: FAIL (offline).

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 508 tests passed, 0 skipped | 22 s |
| Front-end types | pass: no type errors | 9 s |
| Script tests | pass: 103 tests passed, 0 skipped | 40 s |
| Whole app build | pass: app and front end built | 16 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 237 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 204 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 6 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

## The intermittent failure at `autopilot_failure_tests.rs:746`

The test is `a_worker_that_is_about_to_go_on_gets_no_second_message`. Neither patch changes any Rust.

- **Seen here:** the failed run above. It panicked at line 746, on a `crash:` step right after a `reconnect:` step.
- **Seen by T777:** the coordinator reports the same line in the same stage, and that the test passed on its own. T777 pushed
  no report, so that was not checked against its log.
- **On its own** it passed 5 of 5 times here, on tree `6a127ba65ca0e7f1dd5edaa21f08430791d4b566`:
  `cargo test --lib a_worker_that_is_about_to_go_on_gets_no_second_message`
- **Cause:** `docs/reconnect-race.md` on `claude/council-t614-ui-131-08-production-performance-and-reg` describes a race that
  is also in `main`, with the same `crash:` step, seen in 39 of 400 runs under load. Its fix waits for its own pull request.
  Until that lands, a proof of any change can fail there. Passes on its own don't show that the race is gone.
