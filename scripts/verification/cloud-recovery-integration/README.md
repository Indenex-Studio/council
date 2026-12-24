# Combined cloud recovery regression (T503)

T498 to T501 each fix one part of the same incident: a Codex cloud turn whose stream is lost after
Codex acknowledged it. They were written and tested apart. This harness rebuilds the tree that has
all four and runs tests in which they meet. It is integration testing, not a review of any branch.

    python3 scripts/verification/cloud-recovery-integration/run.py                   # about 10 minutes
    python3 scripts/verification/cloud-recovery-integration/run.py --full            # and the whole lib suite
    python3 scripts/verification/cloud-recovery-integration/run.py --pins original   # another pin set

Cloud containers only, like `scripts/proof.py` (run `python3 scripts/proof.py --setup` once first;
in a Codex cloud container set `COUNCIL_PROOF_CLOUD=1`). It needs git, cargo, python3, sh, node and
npm, and the four pinned commits reachable from `origin` or already in the local repository.

## Pin sets

Each file in `pins/` names a base, four commits, the paths each may change, its own tests and the
tree the merge must produce. Results are kept per set, so a newer set never replaces an older result.

| Set | What it is |
|---|---|
| `original` | The pins first assigned: T498 `d012d33f`, T499 `77d268a5`, T500 `f72bae3f`, T501 `e77f0b27`. |
| `refresh` (default) | After T500's corrections: T498 `f2c8ab24`, T499 `6bd5e8c2`, T500 `436712fb`, T501 `a951dd37`. T498, T499 and T501 have the same trees as before. T500 changes `dispatch.rs` and its tests, and now also the existing `projects/tests/cloud_autopilot_tests.rs`, whose tests run in T500's step. |

## What a run does

1. Checks the pin set: each pinned commit is in its branch's history on `origin`, sits directly on
   the pinned base, changes exactly the listed paths, and no path is changed twice. A branch that
   has moved past its pin is not a failure, but the evidence names the newer commit as untested.
2. Rebuilds the combined tree in a disposable git worktree: the base, then the four commits merged
   in task order. It must have the tree hash in the pin set, and every changed path must equal its
   branch's copy.
3. Copies the overlay in: `overlay/cloud_recovery_combined_tests.rs`, `overlay/fake_codex_cloud_recovery.sh`,
   and three lines appended to the test-only module `autopilot_failure_tests.rs` to declare the new
   module. No production source is touched; the run fails if `git status` shows anything else.
4. Builds the front end (the app embeds it) and compiles every target with `cargo test --locked --no-run`:
   the library, the app binary, the lib tests and the integration test programs. This is the
   compile check for `CloudMonitor.disconnect` and the new modules meeting the other branches' code.
5. Runs the combined tests, then each branch's own tests in the combined tree.
6. Writes `evidence/<set>/EVIDENCE.md` and `result.json`, rewrites the summary
   `evidence/EVIDENCE.md` from every set on record, then removes the work folder.

Nothing is retried. A failed step, a step that ran no tests, a missing tool or a timeout is reported
as not passed. Logs stay in the work folder (`--work DIR --keep` to read them) and are not committed:
they hold container paths and generated IDs.

## The combined tests

All five drive the real stream reader, store, restart recovery, planner and autopilot. The only
stand-ins are the CLIs: T498's `fake_codex_cloud_disconnect.sh`, this harness's
`fake_codex_cloud_recovery.sh` (it prints fixed events for whichever task it is asked to resume and
logs each invocation), and the rig's fake Claude. No provider, account or network is used.

| Test | Branches | What it shows |
|---|---|---|
| `t503_interrupted_turn_keeps_cause_receipt_and_reservation_across_restarts` | 498, 499, 500 | A worker's stream closes after the receipt. The cause, the receipt kept at restart and the planner's uncertain reservation all name the same turn. Across two restarts and an expired recovery window nothing is sent, the receipt is written once and the slot stays held. A completed follow-up the user sends releases it. |
| `t503_same_turn_completion_after_a_lost_stream_releases_the_slot` | 498, 500 | The CLI reports a lost stream, then the same turn completes on it. The slot is held while the outcome is unknown and freed by the verified result, and the cause is cleared. |
| `t503_lost_reviewer_is_reported_once_then_its_same_turn_pass_counts` | 498, 500, 501 | A reviewer's stream is lost. After 46 minutes it is reported once (also under concurrent passes), keeps its reservation and is never contacted. The same turn then delivers a pass for the same head: the worker and reviewer finish with no second report. |
| `t503_restart_does_not_repeat_the_report_and_a_new_head_is_reviewed_on_its_own` | 498, 499, 500, 501 | The report is not repeated after a restart or under a restored monitor generation. A new commit gets its own reviewer and passes; the old review is not reported again, counted or contacted. |
| `t503_each_lost_reviewer_is_reported_exactly_once` | 498, 500, 501 | Two workers, two lost reviewers: one report each, naming its own task and head, and both keep their reservations. |

## Observations

These are what the combined code does today. The tests assert them as they are so that a change
shows up; that is not a statement that they are wanted. Each is a question for the branch owners.

1. **The receipt says the turn was not seen to start, although it was (T498 with T499).** T499 reads
   "started" from a monitor that is still connected. In this incident T498 has already detached the
   monitor when Council closes, so the kept receipt has `started: false` and the wording "Whether
   Codex accepted it or rejected it as busy was not observed", for a turn whose `turn.started`
   Council did read. The turn, row, task and generation in the receipt are right.
2. **A lost reviewer gets no receipt and no reservation after a restart (T499, T500 with T501).**
   On `main`, startup marks a read-only Codex cloud thread as stopped without the interruption
   marker. So for a reviewer, T499 keeps no receipt and T500 stops counting it as uncertain, while
   T501 still treats it as outstanding. Before the restart it is counted as uncertain. A worker that
   edits keeps both, as the first test shows.
3. **Restoring a monitor over a lost turn keeps T498's cause**, under automatic recovery and under a
   manual restore, until a new turn's own receipt or a recorded result. This matches T498's intent.

## Limits

- **A restart is simulated.** A test cannot end its own process, so "Council restarts" is a second
  `AppState` on a copy of the database (the worker tests) or on the same file after the old monitor
  was ended and its saved row put back (the reviewer test, as T501's own test does).
- **The 45 minute bound is crossed by back-dating.** The stream reader writes the real record; the
  test then moves that record's saved times 46 minutes into the past. No clock is injected.
- **Model routing is set aside for the reviewer's turn.** The rig has no model registry, so a review
  task's follow-up is refused by routing before the launcher starts. The test blanks the review
  task's routing facts until the launcher has run, then restores them.
- **The lost turn of a reviewer is a follow-up turn**, not the task's first turn, because the rig's
  reviewer starts as a stored record with an acknowledged session.
- Not covered: Claude web sessions next to these (T500's own tests cover their release rules), a
  real `codex` CLI or account, the app window and notices as drawn, and the release build.
- The harness's own `fake_codex_cloud_recovery.sh` is a second stand-in: it shows what Council does
  with those events, not that Codex sends them.

## Results

[evidence/EVIDENCE.md](evidence/EVIDENCE.md) is the summary of the runs on record, written by the
runner: the exact trees, each step's result and counts, and the limitations. Each set's own file adds
the commands, times, tool versions and harness file hashes.

On both pin sets every step passed, with `--full`. **That is not an overall success of the combined
change.** It says that these commands passed on these trees. In particular:

- The coordinator reports review failures in T501's pinned revision: duplicate notes on restart,
  replacement on an ambiguous local failure, and obsolete reminders. None of the five tests here
  reproduces or covers them. The restart test passes in its own scenario (one reviewer, one restart,
  one restored monitor); it does not show that the reported duplicate cannot happen.
- T500 and T501 had already moved past their `refresh` pins when the runs were made. The evidence
  names the newer commits. They are untested here.
- The observations above hold on both sets.

What went wrong along the way, none of it retried silently:

- The first run on record stopped at the pin check: all four branches had moved since the pins were
  assigned. Nothing was built or tested in it. That led to the pin sets.
- The next run failed in the runner's own overlay check, which compared `git status` lines with
  their leading space stripped. Fixed; no test had run.
- While the tests were being written, two of them failed intermittently under parallel load. Both
  were races in the tests, which read and back-dated the monitor's saved record before the live
  monitor had finished writing its notice and quiet warning. The tests now wait for that. After the
  fix, 48 runs of the five tests under sixfold parallel load had no failure (original pins).
- The cargo target folder of the runs on record was reused from earlier builds in the same
  container, so their compile times are not from scratch. A from-scratch compile of the original
  tree's lib tests took 5 min 45 s.
- No tool was missing. `scripts/proof.py --setup` had been run once. `scripts/proof.py` itself was
  not run: this branch adds no product change to prove, and the trees tested here are not this branch.
