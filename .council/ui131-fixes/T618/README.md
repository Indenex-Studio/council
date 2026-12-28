# T618 fixes: search results and chat scrolling

`fix.patch` holds the code and all new tests. Apply it with `git apply` on the exact base below.

| | |
|---|---|
| Base | `4fceddfb7ff45c1c6646e893036a93c74585268b` (codex/council-t618-ui-131-03-command-chat-and-focus-experie) |
| Patch SHA-256 | `993826c00b3d02ebeb2bb93abf00d324e5504ec1e0a98f0d072541d66afcddd8` |
| Patched tree | `5bd0457405d73250ba50d6dce6d593d6f150175b` |
| Tested commit | `33526502d76ad9aea10df2a3d169e34488d32eae` (only in the test container; its tree is the one above) |

`git apply --check` passes on a clean checkout of the base, and applying the patch gives exactly that tree.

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
  without the update banner. It jumps to a notice, a reply and a reply in unloaded history, and measures every
  frame. Run `python3 scripts/search-jump/check.py` (about 20 s). `proof.py` doesn't run it, like the other
  Chromium checks.
- `src/lib/projectChat.mounted.test.ts`: a new test with 230 notices and 205 older replies matching the same
  words. The existing notice jump test expected `scrollIntoView`; it now checks that only the notice list and the
  conversation scroll.

## Results

| Check | Base with the new tests | Patched |
|---|---|---|
| Search jumps, Chromium 159 | 0 of 24 pass | 24 of 24 pass |
| `.centre` scrollTop, worst | 149 px (320 px, banner) | 0 |
| Header and composer movement, worst | 149 px | 0 |
| `.centre` hidden overflow, worst | 52,206 px | 0 |
| `projectChat.mounted.test.ts` | 2 fail (the two above), 16 pass | 18 pass |
| `scripts/arrival/check.py` | 6 of 6 pass | 6 of 6 pass |
| `scripts/chat-layout.py` | fails | fails the same way |

At 1440 px without a banner the base didn't scroll the shell. Those three cases fail there on the hidden overflow alone.

- **`chat-layout.py` already fails on the base**, at "Missing or duplicated reviewer". With that part left out, the
  later measurements match on both trees until both stop at "Expected one copy of r1-reply-0!". Not fixed here.
- The arrival check ran from a copy with Chromium's sandbox off, because it can't start as root in this container.
- **Looks:** 24 before and after screenshots (same widths, with and without banner). The chat at rest and with the
  menu open are identical in all 16. With search open, 1 of 8 was identical. Six differ by 1 of 255 color levels,
  and 320 px with the banner by up to 11 of 255 around the composer. Visual approval of the integrated app is still needed.

## Full proof

`python3 scripts/proof.py --base afa015e47d5ddbfa2a7ae506106873cc41c8487a`, in one cloud container. The isolated
copy had no `origin`, so `main` was named by commit. First run of this commit. Report:

**Council proof: PASS**

Commit `33526502d76ad9aea10df2a3d169e34488d32eae`, tree `5bd0457405d73250ba50d6dce6d593d6f150175b`, on top of afa015e47d5ddbfa2a7ae506106873cc41c8487a `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 508 tests passed, 0 skipped | 21 s |
| Front-end types | pass: no type errors | 10 s |
| Script tests | pass: 103 tests passed, 0 skipped | 44 s |
| Whole app build | pass: app and front end built | 262 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 316 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 273 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 7 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 40 s |
