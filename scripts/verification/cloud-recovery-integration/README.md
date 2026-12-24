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

**The runner deletes only what it created.** Each run makes its own new private folder, inside
`--work` if given and otherwise in the system temporary folder, and removes that folder alone when it
ends, whether it passed or failed. `--work`, `--target` and everything else in them are never emptied
or removed, and a `--work` that is a symbolic link is refused.

**It never runs `git worktree prune`,** and it switches git's automatic housekeeping off for its own
commands. It unregisters only the worktree it created in this run, by its path. Another checkout's
registration stays, also when that checkout's folder is away, as on a drive that is not mounted. If
git cannot unregister the run's own worktree, the script says so and cleans up nothing else.
`test_run.py` checks all of this, the worktree part in a synthetic repository:

    python3 -B -m unittest discover -s scripts/verification/cloud-recovery-integration -p "test_*.py"

## Pin sets

Each file in `pins/` names a base, four commits, the paths each may change, its own tests and the
tree the merge must produce. Results are kept per set, so a newer set never replaces an older result.
All sets are on base `c45a010d`.

| Set | T498 | T499 | T500 | T501 | Combined tree |
|---|---|---|---|---|---|
| `original` | `d012d33f` | `77d268a5` | `f72bae3f` | `e77f0b27` | `eec25cf4` |
| `original-late-verdict` | `d012d33f` | `77d268a5` | `f72bae3f` | `e77f0b27` | `eec25cf4` |
| `refresh` | `f2c8ab24` | `6bd5e8c2` | `436712fb` | `a951dd37` | `efa178db` |
| `refresh-2` | `f2c8ab24` | `6bd5e8c2` | `0ca5f413` | `747ca186` | `409358f9` |
| `refresh-3` | `f2c8ab24` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `e70a6e99` |
| `refresh-3b` | `f2c8ab24` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `e70a6e99` |
| `refresh-4` | `3b7077bf` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `cdde184f` |
| `refresh-5` | `c8274652` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `8541ed91` |
| `refresh-5b` | `c8274652` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `8541ed91` |
| `refresh-6` | `87195ff9` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `90fed09c` |
| `refresh-7` | `e6ff751a` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `019798e0` |
| `refresh-8` | `ca90ddbb` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `72e9d3d5` |
| `refresh-9` | `392e7534` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `2e9aab43` |
| `refresh-9b` | `392e7534` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `2e9aab43` |
| `refresh-10` | `7535fb81` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `061f9e6a` |
| `refresh-11` | `47902e92` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `fb99b643` |
| `refresh-12` (default) | `f01d403d` | `6bd5e8c2` | `dc45f9fa` | `747ca186` | `a0ac662e` |

T499 has the same tree in every set, and T498 up to `refresh-3b`; their later commits there are
empty. In `refresh-4` T498 changes the disconnect record and its notices (`3b7077bf` has the same
tree as `41e120c1`, the commit with that change). In `refresh-5` T498 fixes four review findings
and also changes one assertion in the existing `projects/tests/cloud_launch_tests.rs`, a seventh
path. `refresh-3b` is `refresh-3` again with one of
T500's named cases under the name it has at that pin; see Results. T500 changes
`dispatch.rs` and its tests in each step, and from `refresh` on also the existing
`projects/tests/cloud_autopilot_tests.rs`. T501's fixes for duplicate reports, replacements and
obsolete prompts arrive in `refresh-2`.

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
5. Runs the combined tests, then each branch's own tests in the combined tree, then the cases a
   pin set names one by one, each by its exact name, so a renamed or missing case is a failure.
6. Writes `evidence/<set>/EVIDENCE.md` and `result.json`, rewrites the summary
   `evidence/EVIDENCE.md` from every set on record, then removes its private folder.

Nothing is retried. A failed step, a step that ran no tests, a missing tool or a timeout is reported
as not passed. Logs stay in the run's private folder (`--keep` to read them) and are not committed:
they hold container paths and generated IDs. What git prints on an error goes there too; the
evidence gets only the git subcommand and its exit code, and local paths are replaced in every
recorded detail and command.

## The combined tests

All nine drive the real stream reader, store, restart recovery, planner and autopilot. The only
stand-ins are the CLIs: T498's `fake_codex_cloud_disconnect.sh`, this harness's
`fake_codex_cloud_recovery.sh` (it prints fixed events for whichever task it is asked to resume and
logs each invocation), and the rig's fake Claude. No provider, account or network is used.

| Test | Branches | What it shows |
|---|---|---|
| `t503_interrupted_turn_keeps_cause_receipt_and_reservation_across_restarts` | 498, 499, 500 | A worker's stream closes after the receipt. The cause, the receipt kept at restart and the planner's uncertain reservation all name the same turn. Across two restarts and an expired recovery window nothing is sent, the receipt is written once and the slot stays held. A completed follow-up the user sends releases it. |
| `t503_loss_notice_is_written_once_across_recovery_restarts` | 498, 499 | One notice for the lost stream, carrying the record and neither the message nor the task ID. T499's restart summary and recovery monitor and two restored monitors add none. Control: with the notice and the record's mark both removed, as if Council had closed before writing it, a restore writes it, once, and marks the record again. Needs T498 from `41e120c1`, so only `refresh-4` and later run it. |
| `t503_same_turn_completion_after_a_lost_stream_releases_the_slot` | 498, 500 | The CLI reports a lost stream, then the same turn completes on it. The slot is held while the outcome is unknown and freed by the verified result, and the cause is cleared. |
| `t503_lost_reviewer_is_reported_once_then_its_same_turn_pass_counts` | 498, 500, 501 | A reviewer's stream is lost. After 46 minutes it is reported once (also under concurrent passes), keeps its reservation and is never contacted. The same turn then delivers a pass for the same head: the worker and reviewer finish with no second report. |
| `t503_restart_does_not_repeat_the_report_and_a_new_head_is_reviewed_on_its_own` | 498, 499, 500, 501 | The report is not repeated after a restart or under a restored monitor generation. A new commit gets its own reviewer and passes; the old review is not reported again, counted or contacted. |
| `t503_each_lost_reviewer_is_reported_exactly_once` | 498, 500, 501 | Two workers, two lost reviewers: one report each, naming its own task and head, and both keep their reservations. |

| `t503_report_cut_off_at_the_claim_or_note_is_made_once_by_the_next_start` | 498, 501 | Council exits while reporting a lost review, at the worker's note and at the coordinator's note in turn: nothing is left half-written. The next start reports it once, with the coordinator's note waiting, and a further start and a restored monitor add nothing. |
| `t503_failed_local_monitor_with_unknown_outcome_is_not_replaced` | 498, 501 | After the loss the reviewer's local monitor also fails (its next message is refused before any launcher runs). No second reviewer starts, before or after the one report. |
| `t503_stale_verdict_after_a_head_change_gets_no_reminder` | 498, 501 | The worker commits while the lost review is out; the review's pass or fail for the old head then arrives on the same stream. It counts for nothing, the reviewer is finished without a reminder or any message, and only the new head is reviewed. |

The last three need T501's fixes, so the `original` and `refresh` sets leave them out and say so.
The notice test needs T498's notice mark, so every set before `refresh-4` leaves it out.
The set `original-late-verdict` runs the late-verdict test on the original pins all the same, to have
its real result there on record.
The restart test carries its own control: after the restart it checks that every sign of the task is
still more than 45 minutes old, then removes the record of the report and sees the very next pass
report again. So the review was still due, and only that record held a second report back.

T500's named cases run by exact name in their own step: the two reservation cases in
`cloud_autopilot_tests` (`a_finished_or_silent_claude_session_releases_its_slot_and_files`, whose name
and comment are from `main` and no longer describe what T500 makes it check, and
`a_claude_session_is_silent_only_after_its_branch_was_read`), and from `refresh-3`
`an_unresolved_send_keeps_its_reservations_until_resolved`. At `dc45f9fa` the first is called
`a_finished_claude_session_releases_its_slot_and_files` again, which `refresh-3b` and `refresh-4`
use. They are T500's tests, run on the combined tree; this harness adds no web-session test of its
own.

`refresh-4` also names four of T498's cases: `a_launch_without_a_task_id_stores_no_path_or_prompt_text`
and `launcher_text_is_reduced_to_fixed_words_or_masked` (nothing private in the error of a launch
without a task ID), `cause_survives_restart_and_busy_and_resets_only_on_a_new_turn` (a busy
rejection after the task's receipt keeps the lost turn's record) and
`one_notice_per_disconnect_episode_also_across_turns_and_restarts`.

`refresh-5` names seven: `a_launch_without_a_task_id_stores_no_path_or_prompt_text`,
`an_echoed_prompt_never_decides_the_cause`,
`a_cause_is_timed_when_it_is_first_seen_not_when_the_stream_ends`,
`failed_notice_writes_leave_exactly_one_notice_after_restart`, the busy and notice cases above, and
the updated launch test `a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker`.

`refresh-6` adds two more of T498's: `a_file_name_or_token_in_the_diagnostic_decides_neither_cause_nor_limit`
and `a_loss_before_the_receipt_learns_the_task_the_same_turn_then_pins`, nine in all. `refresh-7`
adds `quoted_values_decide_neither_cause_nor_limit`, ten in all. `refresh-8` adds
`private_text_in_a_multiline_value_never_changes_cause_or_limit` and
`only_the_launchers_own_words_are_classified_and_none_of_them_is_kept`, the test that holds T498's
cases with the spaces U+2003 and U+00A0, twelve in all. The step with T498's own tests runs every
test of its disconnect module besides.

In `refresh-9` that last test is called `only_recognized_statements_at_the_start_of_a_line_are_read`.
T498's multiline test is one test with a table of variants, so its name alone does not show which
variants it holds. For it the pin set lists 26 by name: typographic quotes, guillemets, corner
brackets, a pipe, bare suffixes, the multiline forms, and the positive controls in which the
launcher's own plain statement decides. The tree step fails unless each stands in that test's source
in the combined tree; the named step then runs the test. The test has no branch that skips a
variant, which was checked by reading it, not by the runner.

`refresh-10` adds `a_prompt_that_mentions_streams_keeps_a_real_stream_loss_and_an_echo_stays_generic`
by exact name, thirteen in all, and requires the row `reconnecting.json` in the source of the
statement parser test `only_recognized_statements_at_the_start_of_a_line_are_read`.

`refresh-11` adds `a_limit_is_claimed_only_for_a_verified_capacity_diagnostic`, fourteen in all. The
queue side of a refused launch is T498's updated launch test
`a_refused_launch_goes_back_to_the_cloud_queue_as_the_same_worker`, among the fourteen, with the
rest of `cloud_launch_tests` in T498's own step. The recovery side is T499's step and the combined
tests. All of it runs on the fake CLIs.

`refresh-12` adds `an_echo_cut_inside_a_word_decides_neither_limit_nor_cause` and
`exit_closed_output_and_a_stated_loss_are_each_dated_when_seen`, sixteen in all.

From `refresh-6` on, each set's evidence lists by name the combined tests and the named cases that
the test output reports as run and passed, and a named step fails unless exactly its names passed.

From `refresh-9b` on the runner says that a test ran only if the test output has that test's own
line. Every named case, and every test in the overlay file, is recorded as one of: passed, failed,
ignored, left out by the pin set, or not executed. Until its line is seen a test is "not executed",
so a compilation failure, a failed listing, a crash part-way or totals without test lines leave it
that way. A test that ran without being named fails the step too. The list of a table-driven test's
variants says that the test ran only when that test has its own passing line.

The tool check comes before anything else, also before the first git command, and includes `npx`.
If git itself is missing, the record still names the missing tools and says that the harness commit
was not read.

Before a named step runs, the runner asks the test executable for its list of tests. A name that is
not in it fails the step and is reported, and the step still requires every named test to run.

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
   manual restore, until a recorded result or a new turn (up to `refresh-3b` its receipt, in
   `refresh-4` only once the task has started it). This matches T498's intent.

## What the older records can and cannot show

The runner's logs are not kept, so no record made before `refresh-9b` can be checked against the
test output again. This is what each kind of record rests on:

- `superseded/original`, `refresh`, `refresh-2`, `refresh-3`, `refresh-3b`, `refresh-4`, `refresh-5`,
  `refresh-5b` and `original`: counts only. Which combined tests ran follows from the command, its
  `--skip` filters and the number that passed, not from recorded names. For the named cases the
  runner required the count of an `--exact` run to equal the number of names (from `refresh-3b` on
  also that each name is in the executable's list), and then printed the names it had asked for,
  not names read from the output. That wording, "all N named tests ran and passed", claimed more
  than was recorded.
- `refresh-6` to `refresh-9`: the names of passed tests were read from the output and compared with
  the names asked for. Failed, ignored and unexecuted tests were not told apart in the record, and
  the line about a test's variants said "which ran in the named step" without looking at that step.
  In those four records the step did pass, so the sentence happened to be true there.
- `original-late-verdict`: the failing test's name is from the output; the five that passed are a
  count. It was not run with `--full`.
- Statements in this file about runs made by hand (the control against T501 `a951dd3`, the repeated
  runs under load, the four runs before `refresh-5b`, and the names of the five tests in the
  `original` rerun, which were read from a kept log) are not backed by any evidence file.

The summary marks the count-only records.

## Checking this independently

A reviewer needs a cloud container in which `python3 scripts/proof.py --setup` can finish: it
installs system packages, so it needs `sudo` (or root), and afterwards `cargo` and `xvfb-run` must be
on the path, with node and npm. See [docs/proof.md](../../../docs/proof.md). The harness itself needs
the same tools except `xvfb-run`. Where they are missing, neither the proof nor this harness can run,
and that is a gap, not a pass.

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
the commands, times, tool versions and harness file hashes. Every set was run with `--full` except
`original-late-verdict`, whose record says that the whole lib suite was not run.

**A set in which every step passed is not an overall success of the combined change.** It says that
those commands passed on that tree, within the limits above.

- `original`, the pins this work was assigned, was run again with the corrected runner and tests:
  every step passed on tree `eec25cf4`. Five combined tests ran there, among them the restart test
  with its control (the review is still overdue after the restart, and with the record of the report
  removed the next pass reports again). The three tests for T501's later fixes and the notice test
  are left out for that set, as its evidence says. The first record for these pins, made with the
  first runner and a restart test that could pass for the wrong reason, is kept unchanged in
  [evidence/superseded/original/](evidence/superseded/original/EVIDENCE.md) and is superseded.
- `original-late-verdict` did not pass, and that is its result. It is the originally assigned tree
  `eec25cf4` again with `t503_stale_verdict_after_a_head_change_gets_no_reminder` left in. That test
  ran and failed: after the worker committed and the lost review's verdict for the old head arrived,
  the obsolete reviewer was never finished, and the test timed out waiting for it. The other five
  combined tests and each branch's own tests passed. T501 fixed this after these pins; the same test
  passes from `refresh-2` on. Nothing in the test was changed for this run. The whole lib suite was
  not run again for this set.
- The `refresh` result was made with that first runner and restart test too. It is kept as recorded
  and was not regenerated; `refresh-2` and later hold the same or newer commits of every branch.
- `refresh` holds T501's revision in which the coordinator reported review failures: duplicate
  notes on restart, replacement on an ambiguous local failure, and obsolete reminders. As a control,
  the three newer tests were run once against that T501 revision (its `autopilot.rs` and test file in
  the `refresh-2` tree). All three failed there: a second reviewer was started after the local
  failure, a cut-off report left a claim and a coordinator note without the worker's note, and the
  obsolete reviewer was never finished. They pass on T501's fixed revision. That control was run by
  hand and is not in the evidence files.
- A branch that had moved past its pin when a set was run is named in that set's evidence as untested.
- `refresh-3` did not pass, and its record is kept. Its step for T500's named cases ran 2 of 3:
  the pin set asked for `a_finished_or_silent_claude_session_releases_its_slot_and_files`, a name
  T500 had changed back at `dc45f9fa`. That was an error in this harness's pin data, not a failing
  test. `refresh-3b` is the same tree with the right name, and all three ran and passed.
- `refresh-4`: every step passed, with all nine combined tests, T498's four named cases, T500's
  three, and each branch at its pin on `origin` when it ran. Its notice test had the older control
  described next; the corrected test was not run again on this set.
- `refresh-5` did not pass, and its record is kept. This harness's notice test timed out in its last
  control, after both restarts and both restored monitors had shown one notice. The control removed
  the record's notice mark and waited for a second notice. T498 at `c8274652` looks the notice up by
  a reference made from the record's turn and time, finds it and writes none, which is what its own
  test `failed_notice_writes_leave_exactly_one_notice_after_restart` requires. So the control tested
  the older behaviour: a harness error, not a defect in the combined code. Every other step of that
  run passed. The control now removes the notice and the mark together. The checks for one notice
  across the restarts, and for no message text or task ID in it, are unchanged.
- `refresh-5b` is the same tree with the corrected test: every step passed, with all nine combined
  tests, T498's seven named cases and T500's three. Before it was recorded, the nine tests passed
  four times in a row on that tree, with one to four test threads. T498 had moved on again when
  this set ran; the evidence names the newer commit, which no run here tested.
- `refresh-6`: every step passed on tree `90fed09c`, with all nine combined tests
  (the restart test and its control among them), T498's nine named cases and T500's three, each
  listed by name in its evidence. T498 had moved on again when it ran; the evidence names the newer
  commit, which no run here tested.
- `refresh-7` is the first run with the runner that never prunes worktrees: every
  step passed on tree `019798e0`, with nine combined tests, T498's ten named cases and T500's three,
  and each branch at its pin on `origin` when it ran.
- `refresh-8` every step passed on tree `72e9d3d5`, with nine combined tests,
  T498's twelve named cases and T500's three, and each branch at its pin on `origin` when it ran.
- `refresh-9` is the newest set: every step passed on tree `2e9aab43`, with nine combined tests,
  T498's twelve named cases and T500's three, the 26 named variants of T498's multiline test present
  in its source, and each branch at its pin on `origin` when it ran. T498's later commit `7cf763c9`
  changes no file, so it was not run separately.
- `refresh-9b` is the `refresh-9` tree recorded with the runner that reads each test's own output
  line: every step passed, and each of the nine combined tests, T498's twelve named cases and
  T500's three is listed as passed from its line.
- `refresh-10`: every step passed on tree `061f9e6a`, with nine combined tests,
  T498's thirteen named cases and T500's three, each listed as passed from its own output line, and
  the `reconnecting.json` row present in the statement parser test, which passed. T498 had moved on
  when it ran, to `157c7862`, which has the same tree as the tested commit but was not run itself.
- `refresh-11`: every step passed on tree `fb99b643`, with nine combined tests,
  T498's fourteen named cases and T500's three, each listed as passed from its own output line, and
  each branch at its pin on `origin` when it ran.
- `refresh-12` is the newest set: every step passed on tree `a0ac662e`, with nine combined tests,
  T498's sixteen named cases and T500's three, each listed as passed from its own output line, and
  each branch at its pin on `origin` when it ran.
- A generated Python bytecode file was committed by mistake in one checkpoint (`952ee742`) and
  removed in the next. The folder's `.gitignore` now keeps bytecode out.

What went wrong along the way, none of it retried silently:

- **Every run up to `refresh-6` ended with `git worktree prune`,** which drops the registration of
  any worktree whose folder is away, not only the run's own. A review reproduced that on an
  unrelated offline worktree. In the container of the runs on record the repository had no other
  worktree, but the runner was unsafe anywhere else. It is fixed as described at the top, and no
  set was rerun with the old runner after the finding.
- **An independent review of this harness failed, rightly, on three points.** The first runner
  removed the whole `--work` folder at the end, with anything else in it. In the restart test,
  ending the old monitor reset the reviewer's last-changed time, which gave it a fresh 45 minutes and
  made the "no second report" check pass for the wrong reason. And raw git error text could reach
  the evidence. All three are fixed, and `test_run.py`, the restart control and the scrubbing cover them.
- The first run on record stopped at the pin check: all four branches had moved since the pins were
  assigned. Nothing was built or tested in it. That led to the pin sets.
- The next run failed in the runner's own overlay check, which compared `git status` lines with
  their leading space stripped. Fixed; no test had run.
- Two of the first five tests failed intermittently under parallel load while they were being
  written. Both were races in the tests, which read and back-dated the monitor's saved record before
  the live monitor had finished writing its notice and quiet warning. The tests now wait for that.
  The eight tests then passed 20 times out of 20 under fourfold parallel load (`refresh-2` tree).
- In the local-failure test, a message queued together with the monitor's restore was sometimes sent
  and sometimes left waiting, depending on when the lost message was acknowledged. That was not
  investigated. The test now restores the monitor, waits for it to go quiet, acknowledges, and only
  then sends, which behaved the same in every run.
- That test does not go on to a provider-reported failure and the replacement that follows; T501's
  own test covers that on a stored record.
- The cargo target folder of the runs on record was reused from earlier builds in the same
  container, so their compile times are not from scratch. A from-scratch compile of the original
  tree's lib tests took 5 min 45 s.
- No tool was missing in this container. `scripts/proof.py --setup` had been run once.
