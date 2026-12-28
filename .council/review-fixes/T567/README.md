# Correction patch for T567 (findings B1-B3 of review T757)

`fix.patch` applies to `199b40a05525d318786671495de4c6aaf97bf90e` (branch
`claude/council-t567-complete-reviews-1-of-3-persist-coverage`) and to nothing else. That branch was not changed.
This branch holds only this folder on top of `main`.

    git checkout 199b40a05525d318786671495de4c6aaf97bf90e
    git apply --check fix.patch && git apply --index fix.patch
    git write-tree    # 9ec5fd587a0746cc146dd138a8110a5c91d510e9

SHA-256 of the patch: `71739b77a7c07a56ebfef0eb5cb4e240155683a3366cc5155c0980288f2e2d72`. Checked in a fresh checkout of the pinned commit:
it applies without whitespace errors and gives exactly that tree, the one the proof below ran on.
It adds no change to release gates, permissions, settings or `scripts/proof.py`.

## B1: a blocked recheck changes no finding

- `store.rs` `save`: an `R` item marked `blocked` is left out of everything the report closes, for every verdict.
- `mod.rs` `check`: the same finding reported under its first id (`F1`) while its `R` item is `blocked` is refused as a
  contradiction, as it already was under `R1`. `save` refuses it too and then saves nothing.
- Tests: `a_blocked_recheck_changes_no_finding` (BLOCKED, and FAIL with another finding; same reviewer, another one,
  and the next commit) and `a_blocked_recheck_leaves_the_blocker_open` (all three routes through `record_verdict`):
  another reviewer's PASS is recorded and `review_gate` still refuses because of R1, the next commit's brief lists
  `[R1]`, one correction before and after, and the reviewer's own complete PASS then opens the gate.

## B2: a number is the whole word

- `decisions.rs` `names`: the word after "thread" or "worker", and after `T`, has to be exactly the worker's number.
- Tests: `only_reviews_under_way_at_the_update_are_legacy` now gives both workers fixed ids that start with the other
  one's number. `an_id_names_no_other_worker` has fixed ids, an all-digit first group, the usual ways to write a
  number, and the scope of a user's answer.
- The first test, repeated on its own: 0 failures in 600 runs (the review saw 9 in 600).

## B3: any newer word that isn't a plain waiver ends the waiver

- What grants a waiver is no wider: the same sentence forms and the same exact command match (`same`, `runs`, `exempts`).
- What takes it back is wider (`proof.rs`: `mentions`, `asks`, and the rest of the text in `waives`):
  the command inside a longer line, a script by any path or starter, other options, no code marks, code blocks,
  "run it after all", "run the tests", "not true", and for the project's proof any word "proof".
- In one text, the rest of the paragraph and the next bullet or paragraph count too ("Only on Windows.").
- `checklist.rs` `waived`: the same for messages, for answers, and for a question that names the command ("Should
  scripts/proof.py still run?" "Yes"). A waiver in the user's instructions is taken back the same way.
- Tests: `a_newer_request_takes_the_waiver_back` (all three routes, 7 later messages and 4 same-message conflicts):
  each PASS without the proof is refused, nothing is recorded or charged, and the publication gate stays shut. A fresh
  plain waiver then passes and opens it. Also `a_waiver_ends_with_the_next_word_about_the_command`,
  `a_command_is_known_by_what_it_starts`, and new cases in `the_projects_own_proof_cant_be_replaced`.

`docs/review-rounds.md` says the same for all three.

## The tests catch the faults

With the new tests and the old sources of `store`, `decisions`, `checklist`, `mod`, `proof` and `report`, all six that
can be built that way fail: `a_blocked_recheck_changes_no_finding`, `a_blocked_recheck_leaves_the_blocker_open`,
`an_id_names_no_other_worker`, `only_reviews_under_way_at_the_update_are_legacy`,
`a_newer_request_takes_the_waiver_back`, `the_projects_own_proof_cant_be_replaced`. The two others live in `proof.rs`.

## Proof of the patched tree

One cloud container, first run of this commit. The commit named is the patch on top of `199b40a0`, local to the container;
the tree is what `git write-tree` gives above.

**Council proof: PASS**

Commit `0093f4bdb827386978d256d124da6e629d098df3`, tree `9ec5fd587a0746cc146dd138a8110a5c91d510e9`, on top of origin/main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

Ran with Ubuntu 24.04.5 LTS, rustc 1.100.1 (20ddd0171 2026-11-25), node v22.24.0, WebKitGTK 2.52.6.

| Check | Result | Time |
|---|---|---|
| Front-end tests | pass: 490 tests passed, 0 skipped | 17 s |
| Front-end types | pass: no type errors | 6 s |
| Script tests | pass: 103 tests passed, 0 skipped | 38 s |
| Whole app build | pass: app and front end built | 53 s |
| Rust, coordinator and worker, and device tests | pass: 1260 tests passed, 14 skipped | 338 s |
| Orchestration without the desktop | pass: 1253 tests passed, 11 skipped | 296 s |
| Artifact sandbox in the real app | pass: real window blocked every escape attempt and drew a diagram | 6 s |
| Real app opens, closes and reopens | pass: window drawn on both starts, Everything kept | 40 s |


## Disputes and limits

- No finding is disputed.
- B3 errs on the strict side. "Run the tests" said later also ends a waiver of `make old-test`, and so does a later
  prose "the proof isn't needed", which isn't the plain form. The user can waive it again in the plain form.
- A conflict in words that name neither the command, the tests, the proof nor "it" can't be recognised.
- Through the Codex and web intakes a second verdict on the same commit is still not read (N2 of the review). The tests
  reach the shared `record_verdict` for those routes. N1 to N3 were logged as not blocking and are not touched.
- Nothing live was used: no provider, no publication, no release.
