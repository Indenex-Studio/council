# T620 fixes: review evidence and worker selection (T730 R1 to R3, T776 R1 and R2)

`fix.patch` changes behavior only. It's for coordinated integration; T620's own branch was not touched.

| | `fix.patch` | `t769-incremental.patch` |
|---|---|---|
| Use | All fixes, for T620's source | Only the T776 correction, for the T769 combined tree |
| Applies to | commit `09b221f2112804c03a2ce71dc34c37f4095c4222` (`codex/council-t620-ui-131-05-revision-bound-review-and-evid`) | tree `51f5fc54a3ee66694b3cbd2eff618ed2dceaa0d1`: `combined.patch` of `611d6c5706faac89a7c3e2c241bf7aaaeb67153e` on `main` |
| Patch SHA-256 | `b1d5c1af70fee1262cc4ea5051560e283c13209fb8a43ae505aa7f8b0b576674` | `f47ab9ffbd2470d23b6d590e5e95d64f4e8e53959fb17f5326a36e9548f033a7` |
| Tree after applying | `bea6d33d46bd4510a942c235fc302008de6f3b85` | `3f43a41b28f5f1ade5a2652d819178b91c42eeb1` |
| Full proof | passed on run 2; run 1 failed one Rust test, see below | passed on run 1 |

`main` is `afa015e47d5ddbfa2a7ae506106873cc41c8487a`. The tested commits existed only in the cloud container, so compare trees.
This `fix.patch` replaces the earlier one (`b0aae164c3a1fa16a3644e562b297cc79034dc97b51685dfc26201d9cd569eb6`), which T769 contains.
Don't put `fix.patch` on T769's tree; use the increment. It changes `reviewEvidence.ts` and the mounted test, nothing else.

## Apply and check

```bash
git checkout --detach 09b221f2112804c03a2ce71dc34c37f4095c4222
git apply --check fix.patch && git apply --index fix.patch   # give the path to this file
git write-tree                                               # must print the tree above

# T769: apply its combined.patch to main first, as its README says, then
git apply --check t769-incremental.patch && git apply --index t769-incremental.patch
git write-tree
```

Both were done in fresh clones: `git apply --check --whitespace=error` passed and the trees matched.

## What changed

**R1, reviewers.** Each reviewer's latest verdict at the exact shown commit counts, as in `critical_verdicts`.
- The reviewer is the account recorded with the verdict (`by_account`), from whichever thread. A thread that switches accounts
  doesn't hide the first account's failure. The same account's later verdict from another thread replaces its earlier one.
- A thread that switched accounts gives one pass at most: its newest verdict's. An older pass isn't revived.
- Verdicts recorded without an account go by their thread, as in `decide`. They and an account's verdicts never replace each other.
- Any standing failure shows Failed, with every such reviewer's findings under "Blocking findings". Others' passes are listed under "Review notes".
- Only the same reviewer's later verdict at that commit replaces a failure.
- A pass without a reviewer, by the worker itself or by a thread that isn't in the project is unconfirmed. So is a pass by the coordinator, which `eligible_reviewer` doesn't accept either.
- A failure still counts when its reviewer's thread is gone. One without any reviewer is unconfirmed, but no pass outweighs it.
- A pass is also unconfirmed while the dashboard counts a failure that isn't loaded. "Load earlier evidence" settles it.
- A failure that names no full commit keeps a pass unconfirmed, also once it is loaded, until that reviewer gives a later verdict here.

**R2, corrections.** Messages and invalidated reviews of an earlier commit no longer touch the shown commit's
author report or sign-off request. A message after the shown commit's own review still makes both unconfirmed and
disables the request. The same holds for the optional T615 selector while it describes that earlier review. A
newer review that isn't loaded still makes everything unconfirmed. So does a latest review that names no full commit, before and
after "Load earlier evidence" brings it in, however old it is.

**R3, project reload.** The effects follow the project's ID, not its object. A reload with the same ID keeps the
selected worker, evidence and limit and reads nothing again. Another ID starts over.

**Look.** The `<style>` block is byte for byte the same. Text, headings and controls are the existing ones; when several
reviewers count, the existing section repeats its label, text and link for each. No new pictures were made. The
integrated app still needs the visual approvals.

## Tests

`npx vitest run src/views/reviewDashboard.mounted.test.ts`, before and after:

| Code | T620 | T769 combined |
|---|---|---|
| T620 as reviewed (`09b221f2`), with the first correction's 31 tests | 17 failed, 14 passed | |
| First correction, with the 38 tests of now | 6 failed, 32 passed | 6 failed, 32 passed |
| This correction | 38 passed | 38 passed |

The seven new tests are the three T776 cases and their edges: an account switch within a thread (failure kept, and no old pass
revived), the same account in another thread, and an older review without a full commit loaded by pagination (pass, failure, short
commit, and next to another reviewer's pass). All but the test that no old pass is revived fail on the first correction.
R3's test (selection, evidence and limit) is unchanged and passes.

Not tested: real accounts, a screen reader, or the running app's Review page with real data. The T615 selector was simulated.
Not changed: for critical work the backend also requires that the reviewer's thread still has the recorded account. The page
doesn't know which work is critical, so its "Recorded pass" isn't permission to publish.

## Full proofs

Each tree was proven in its own fresh clone, with its own packages and build folder, in one Claude cloud container. No
build or result of the earlier proof of `d0b15736` was reused, only the container's tools and download caches.

### T769 combined tree with the increment: passed on its first run

**Council proof: PASS**

Commit `152a1208ded986962f4138477d168dccf03b969e`, tree `3f43a41b28f5f1ade5a2652d819178b91c42eeb1`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 806 tests passed, 0 skipped | 41 s |
| Front-end types | pass: no type errors | 13 s |
| Script tests | pass: 103 tests passed, 0 skipped | 44 s |
| Whole app build | pass: app and front end built | 284 s |
| Rust, coordinator and worker, and device tests | pass: 1203 tests passed, 14 skipped | 336 s |
| Orchestration without the desktop | pass: 1196 tests passed, 11 skipped | 273 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 9 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

### T620 tree: first run failed, second run passed

Run 1 failed in "Orchestration without the desktop" only: 1189 passed, 1 failed, 11 skipped. The other checks passed. The test:
`projects::autopilot_failure_tests::a_worker_at_its_usage_limit_continues_by_itself_after_the_reset`
(`autopilot_failure_tests.rs:624`, the worker had moved to another account).

- This patch has no Rust. `src-tauri` is the same tree as `main`, `7316b9c33401ccdb1d8e28e8d9634d8a1a4ca840`.
- The same test binary then passed that test 20 of 20 times: 4 alone, 16 at once.
- Likely cause, from reading the code and not reproduced: `continue_after_limit` finds the limit still active, then
  `limit_fallback` reads the clock again. If the reset falls in between, the worker moves instead of continuing. The test's reset is
  4 seconds away, so it can hit that moment. It is on `main` and was left alone. It deserves its own fix.

Run 2, the whole proof again on the same commit and clone, so its builds were incremental:

**Council proof: PASS**

Commit `3d550a1a01161fd2d027645daff40f3aaf07f4b5`, tree `bea6d33d46bd4510a942c235fc302008de6f3b85`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

**Run 2 of this commit in this container.** Earlier: FAIL (offline).

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 528 tests passed, 0 skipped | 20 s |
| Front-end types | pass: no type errors | 9 s |
| Script tests | pass: 103 tests passed, 0 skipped | 40 s |
| Whole app build | pass: app and front end built | 16 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 250 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 212 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 6 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |
