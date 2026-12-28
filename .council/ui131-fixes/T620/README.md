# T620 fixes: review evidence and worker selection (T730 R1 to R3)

`fix.patch` changes behavior only. It's for coordinated integration; T620's own branch was not touched.

| | |
|---|---|
| Base | `09b221f2112804c03a2ce71dc34c37f4095c4222` (`codex/council-t620-ui-131-05-revision-bound-review-and-evid`), on `main` `afa015e47d5ddbfa2a7ae506106873cc41c8487a` |
| `fix.patch` SHA-256 | `b0aae164c3a1fa16a3644e562b297cc79034dc97b51685dfc26201d9cd569eb6` |
| Tested tree | `d0b157365223da8fc4e908cab95c7bf245baf913` |
| Tested commit | `266f9088ab4b9159a9cdbb395b5d517f3381e22e`, the base plus this patch. It existed only in the cloud container, so compare the tree |
| Files | `src/views/ReviewDashboard.svelte`, `src/views/reviewEvidence.ts`, `src/views/reviewDashboard.mounted.test.ts` |

## Apply and check

```bash
git checkout --detach 09b221f2112804c03a2ce71dc34c37f4095c4222
git apply --check fix.patch && git apply --index fix.patch   # give the path to this file
git write-tree                                               # must print the tested tree
```

This was done in a clean worktree at the base: `git apply --check --whitespace=error` passed and the tree matched.

## What changed

**R1, reviewers.** Each reviewer's latest verdict at the exact shown commit counts, as in `critical_verdicts`.
- Any standing failure shows Failed, with every such reviewer's findings under "Blocking findings". Others' passes are listed under "Review notes".
- Only the same reviewer's later verdict at that commit replaces a failure.
- A pass without a reviewer, by the worker itself or by a thread that isn't in the project is unconfirmed. So is a pass by the coordinator, which `eligible_reviewer` doesn't accept either.
- A failure still counts when its reviewer's thread is gone. One without any reviewer is unconfirmed, but no pass outweighs it.
- A pass is also unconfirmed while the dashboard counts a failure that isn't loaded. "Load earlier evidence" settles it.

**R2, corrections.** Messages and invalidated reviews of an earlier commit no longer touch the shown commit's
author report or sign-off request. A message after the shown commit's own review still makes both unconfirmed and
disables the request. The same holds for the optional T615 selector while it describes that earlier review. A
latest review that names no commit, or a newer one that isn't loaded, still makes everything unconfirmed.

**R3, project reload.** The effects follow the project's ID, not its object. A reload with the same ID keeps the
selected worker, evidence and limit and reads nothing again. Another ID starts over.

**Look.** The `<style>` block is byte for byte the same. Text, headings and controls are the existing ones; when several
reviewers count, the existing section repeats its label, text and link for each. No new pictures were made. The
integrated app still needs the visual approvals.

## Tests

`npx vitest run src/views/reviewDashboard.mounted.test.ts`, the same test file on both:

| Code | Result |
|---|---|
| Base code | 17 failed, 14 passed |
| Patched code | 31 passed (10 existing, 21 new) |

The base failures cover all three findings: standing failures and reviewer identity (R1), evidence after a correction (R2) and
a same-ID reload (R3). Four new tests also pass on the base. They guard behavior that must stay: another commit's failure
doesn't count, a message after the commit's own review invalidates (after a pass and after a failure), and a review of
a commit that isn't shown leaves everything unconfirmed.

Not tested: real accounts, a screen reader, or the page inside the app, which doesn't mount it yet. The T615 selector
was simulated from its published types.

## Full proof

`python3 scripts/proof.py` in one Claude cloud container, first run of this commit:

**Council proof: PASS**

Commit `266f9088ab4b9159a9cdbb395b5d517f3381e22e`, tree `d0b157365223da8fc4e908cab95c7bf245baf913`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 521 tests passed, 0 skipped | 24 s |
| Front-end types | pass: no type errors | 12 s |
| Script tests | pass: 103 tests passed, 0 skipped | 44 s |
| Whole app build | pass: app and front end built | 310 s |
| Rust, coordinator and worker, and device tests | pass: 1197 tests passed, 14 skipped | 352 s |
| Orchestration without the desktop | pass: 1190 tests passed, 11 skipped | 307 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 8 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 41 s |

