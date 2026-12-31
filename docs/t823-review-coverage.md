# T823: the review redesign against main after PR #140

Evidence only: no product code changed, and this is not a review verdict.

**Inspected main:** `cac77c0272093d4705de2a189666355755c8e41a`. The task named `34a43bde` as last observed;
#171, #178, #185 and #188 landed in between, and line numbers here are from `cac77c0`. PR #140 merged as `23adbd1a`.

**In short.** Most of T567 to T569 is on main through #140 and #170, on other tables than T567 uses.
Don't merge or rebase T567. Close the gaps below as small changes to `delivery.rs` and `autopilot.rs`.
The worst ones: a failed cloud review can be lost for good when GitHub is unreachable; a pass doesn't have to say
what was checked; a blocking problem found after the correction went out doesn't reach the owner.
Much of the coverage holds only for work the coordinator started with "One owner" on (see the next section).

Paths are relative to `src-tauri/src/`; `D` is `projects/delivery.rs`, `A` is `projects/autopilot.rs`.
**[probe]**: reproduced on `cac77c0` with a throwaway test, which isn't committed. **[read]**: from the code only.

## What applies only to enrolled work

Main has two kinds of work (D:7, D:94). A worker is **enrolled** when the coordinator starts it to edit files while
"One owner" (`single_owner`, on by default) is on (`mcp/tools.rs:715`). Not enrolled: workers the user starts, graphical
work, and work started before the upgrade or while the setting was off. Rows marked **(E)** hold only for enrolled work.

**G14 [probe for the handoff, read for the rest]** Work that isn't enrolled has:
- no rounds, rechecks or numbered findings: a verdict is only a timeline entry (`mcp/tools.rs:545`), and `unrelated` isn't parked;
- no "two full readers" check for critical work (`projects/publication.rs:81`), though it still needs passes from two accounts;
- no late findings kept once the branch has moved on (`mcp/tools.rs:477`);
- a correction sent while another review is still running (A:513). With one failure and one review outstanding,
  `decide` gives `Wait` for enrolled work and `Correct` for the rest.

The early correction is a defect with a small fix (change 9). Whether the other kinds of work should be enrolled at all is a
policy choice for the user: D:7 says it is meant this way, and `existing_work_survives_the_upgrade_and_the_way_back` checks it for older work.

## T567: complete, structured, exact, independent reviews

| Requirement | On main, with its test | Gap |
|---|---|---|
| Complete coverage (E) | One full review, then rechecks: `plan_rounds` D:541, `review_contract` D:558. `one_whole_review_one_correction_and_a_recheck_of_the_findings_only` | **G1 [probe]** A pass needs only a summary. "Read in full" (D:523) records the kind of review asked for, not what was checked. **G2 [probe]** A verdict from a reviewer without a round is stored as `full` (D:747, D:787), so two of those meet the "two full readers" part of the critical gate (`projects/publication.rs:82`) |
| Validated structured findings (E) | Local reports need problem, steps and acceptance (`judge` D:676). Numbered `F1…`, stored in one transaction with the verdict. `a_recheck_fails_only_for_what_belongs_to_it`, `a_cloud_verdict_is_read_whole_and_never_lost_over_its_form` | **G3 [probe]** Cloud reports aren't held to that: a bare failure becomes a finding with empty steps, acceptance and evidence |
| Exact SHA | Checked against the live head in `record_verdict` (`mcp/tools.rs:501`), against the round in D:743 (E), and against the start commit for cloud (A:3399). `only_verdicts_at_the_current_head_count`, `a_web_reviewers_verdict_on_another_commit_does_not_count` | None found for reviewers with a round |
| Independent critical dual review | Two accounts, neither the author's, each having read the work in full (the last part E): `orchestration/dispatch.rs:725`, `required` A:1769. `critical_work_is_read_whole_by_two_accounts`, `critical_publication_requires_two_distinct_reviewers_on_the_current_sha` | Local and Codex cloud only. **Claude web is refused for critical work on purpose** (A:3012; `critical_work_models_and_policies_stay_blocked`). Both accounts may be of one provider unless `review_mode` is `require`. These are policy choices for the user, not defects |

## T568: one handoff, IDs and targeted rechecks

| Requirement | On main, with its test | Gap |
|---|---|---|
| One combined handoff after all reviews | For enrolled work, `decide` waits for every outstanding review (A:513). For the rest it doesn't: see G14. For both, one `correct` claim per head (A:1469). `one_whole_review_one_correction_and_a_recheck_of_the_findings_only` | **G4 [probe]** A finding recorded at the same head after the handoff is stored as F2, but the owner isn't told. The next reviewer is, so it can cost another correction |
| Deduplicated (E) | Same normalised title only (`same_problem` D:734). `a_repeated_title_keeps_its_new_evidence` | **G5 [probe]** One defect in two wordings gets two IDs. Two defects with one title in different files share one ID, and resolving it closes both |
| Stable IDs, disputes and fixes by ID (E) | IDs are stable; reviewers resolve or keep each (`a_pass_answers_every_finding_it_may_answer`) | **G6 [read]** The owner can't answer per ID. A dispute without a commit ends in an escalation (A:1521) |
| Unrelated follow-ups don't block (E) | Parked, not findings. `a_cloud_recheck_does_not_turn_unrelated_work_into_a_blocker` | **G7 [read]** Parked after the verdict's commit (D:797), so an exit in between loses them. `keep_late_findings` drops them when the new head has already passed (`mcp/tools.rs:485`) |
| Recheck covers impact (E) | Open findings plus `git diff since..head` | **G8 [probe]** The brief doesn't mention base movement, so changes merged from main are mixed in with corrections |
| Mandatory independent proof | Asked for in words; it depends on where the review runs. **Cloud, one step:** `review_brief` (`projects/cloud.rs:196`) tells the reviewer to find out whether it can run the checks the repository requires, never to pass when one can't run (end with BLOCKED), and to follow `AGENTS.md`. **Two steps:** the tester also gets `TESTER` (`projects/split_review.rs:40`, added at A:3134): "Run every check the repository requires, at exactly this commit". Codex then reads that report and builds nothing (`projects/split_review.rs:48`). `codex_reviews_here_once_the_tests_are_in`. **Local, one step:** the brief offers `verify` and says to name a check that couldn't run (A:2930) | **G9 [probe for the texts, read for the gate]** No gate reads the evidence: `record_evidence` (D:191) stores a claim, so a pass without the required proof is accepted. A one-step cloud review isn't told outright to run that proof, only not to pass if it can't. A local one doesn't say that a check that couldn't run rules out a pass. The round's own contract (D:558) says nothing about it |

## T569: recovery, limits and late verdicts

| Requirement | On main, with its test | Gap |
|---|---|---|
| Durable recovery on restart | Claims in `autopilot_actions` (A:148), rounds and findings in SQLite. `a_restart_neither_repeats_the_report_nor_disturbs_the_lost_review`, `a_verdict_that_arrives_during_a_pause_is_kept_and_acted_on_after_it` | **G10 [probe]** GitHub unreachable for four passes: the cloud FAIL is marked handled (A:3481) without being stored, and the same answer is ignored once GitHub is back. **Belongs to PR #132.** Also **[read]** an exit between sending a correction and `complete` (A:1517) may send it again after 5 minutes |
| One active turn per slot | Numbered `review:N` claims, adoption of orphans (A:1667). `a_review_launch_without_a_task_id_is_never_repeated`, `a_queued_replacement_never_starts_after_the_verdict_is_in` | None found |
| Late contradictory verdicts | A failure stands against another's pass (`projects/publication.rs:96`); late findings go to the next review (E). `disagreement_and_late_verdicts_unlock_nothing`, `a_late_failure_keeps_its_findings_for_the_next_review` | **G11 [probe]** A failure at the accepted head after "done" blocks publication, but starts no correction and no escalation: the overview says "Closed without an accepted review", waiting for nobody. A cloud reviewer's second, opposite verdict at one SHA is ignored (A:3412) **[read]**: PR #132 |
| Two corrections per real round | `DEFAULT_CORRECTIONS` A:78, counted from completed claims A:1123. `failure_goes_back_then_escalates_at_the_limit` | **G12 [read]** `max_retries` (A:1096) replaces the two and is also the crash budget, so a task can set more |
| Exclusions | Blocked and missing reviews send no correction. `a_blocked_reviewer_is_neither_replaced_nor_held_against_the_worker` | **G13 [probe]** Every corrected head counts. Two rechecks that resolved everything listed, and failed only on something missed earlier, used up the limit. Rounds don't record "base only" either, so such a head counts too. What a recheck does with a missed ordinary defect, even a crash on start, depends on the report's form (`judge` D:676). **Local:** refused, to be reported as unrelated. **Cloud, with steps:** refused the same way, and the reviewer is asked again. **Cloud, without steps or as prose:** recorded as a new open finding, prose as a "regression" (`prose_in_a_failed_recheck_reaches_the_owner`). So the careful report is refused and the vague one counts |
| Single escalation | One claim per head (A:2426). `repeated_failures_escalate_once_and_keep_dependents_held` | **[read]** A second, different reason at the same head is silent, and a new head may escalate again. Acceptable if "single" means per head; needs a decision if it means per deliverable |

## Smallest safe changes, in order

Each is one pull request with its regression test. None needs T567's code.

| # | Change | Regression test |
|---|---|---|
| 1 | **G10:** finish PR #132 on current main. Don't fix it twice | Its own: four failed GitHub passes, then the FAIL is recorded once |
| 2 | **G2:** store the mode as `unassigned` without a round; `readers` counts only `full`. Leave stored verdicts alone. `each_account_reads_all_of_critical_work_before_it_rechecks` relies on today's behaviour, so give it rounds | Two verdicts without a round: `whole_readers` is 0 |
| 3 | **G1, G3:** add `checked` (`requirement`, `how`, `evidence`) to `Report` and a `COUNCIL_CHECKED:` line. A full pass without it, or a cloud finding without steps or acceptance, is `Incomplete`, which already asks the reviewer again. After the one reminder keep a failure as it is: never lose a FAIL over its form | Empty pass refused; bare cloud FAIL asked once, then kept |
| 4 | **G4, G11:** key the claim by head and finding IDs (`correct:F2`), and send a supplement that doesn't count as another correction. A failure after "done" reopens the work or escalates once | A finding after the handoff reaches the owner once, also after a restart; a failure after "done" isn't left to nobody |
| 5 | **G8, G9:** save the base with the round; have the contract separate base changes from corrections. Leave the cloud brief and `TESTER` as they are, and add only what is missing: tell one-step reviewers outright to run the required proof, tell local ones that a required check that couldn't run rules out a pass, and have the gate read the reviewer's evidence where the project requires a proof | Recheck after merging main names both ranges; one-step cloud and local briefs both ask for the proof; a pass without it is refused |
| 6 | **G5, G6:** let the owner answer each ID with `fixed`, `disputed` or `same_as`. The reviewer decides; an owner's answer closes nothing. Merge equal titles only when the evidence names the same place | Disputed F1 stays open until a reviewer resolves it; one title in two files gives two IDs |
| 7 | **G12, G13:** log the cause of each correction (`finding`, `missed`, `base`), count only `finding`, cap at two, and keep `max_retries` for crashes. Keep a separate total cap so excluded rounds can't loop. Let a missed blocking defect fail a recheck as `missed`, by one rule for local reports and every cloud form | A missed crash becomes an open `missed` finding from a local report, from a `COUNCIL_FINDING` with steps, from one without, and from prose. Missed and base-only rounds leave the budget alone; the total cap still ends it; `max_retries: 5` still gives two |
| 8 | **G7:** park unrelated work inside the verdict's transaction, and in the settled late branch | A forced parking error rolls back the verdict; late unrelated work is parked |
| 9 | **G14:** drop `f.owned` from the wait at A:513, so all work waits for its outstanding reviews. Enrol nothing new without the user's decision | `decide` with one failure and one outstanding review gives `Wait` with `owned` false as well as true |

## Overlap with T567

`4370d542b3c909c6fd0e47b2645702ab8fd117e7` was available and read as data; nothing was imported. It branched at `f868e63`,
before #140, and changes 35 files (+7399/−157).

- **Tables collide [probe].** Both create `review_rounds` and `review_findings` with different columns. T567's `init` stops
  when `review_rounds` exists, so on a database from main `review_reports`, `review_answers` and `review_opinions` are never created.
- **Merging conflicts** in `mcp/tools.rs`, `projects/{autopilot,publication}.rs`, `projects/tests/cloud_autopilot_tests.rs`,
  `store/mod.rs` and `tests/integration.rs` (a trial `git merge-tree`).
- **Two of everything:** its R numbers beside F numbers, its own gate beside `settled`.
- **Still useful as an idea:** its checklist of requirements, acceptance, files and proof. Change 3 is the small form of it.
- Its last review found on GitHub (T816, on `80b68ed6`) failed. No review of `4370d542` itself was found.

**PR #132 (T562)** stays separate. It is open at `194f58ba` and conflicts with main. It covers G10 and contradictory cloud
verdicts. Its last review found on GitHub (T742) failed.

## What was run, and what wasn't

- Throwaway tests on a separate clone of `cac77c0`: 6 in `delivery_tests.rs`, 4 in `delivery_flow_tests.rs`, 1 in
  `cloud_autopilot_tests.rs`, plus a SQLite check of the two schemas. All ran in a Claude cloud container.
- After the first review of this report, 3 more: the whole cloud brief beside the round's contract (G9), `decide` for enrolled
  and other work (G14), and the three cloud forms in a recheck (G13).
- Change 9 was tried on that clone: `decide` then waits in both cases, and the 245 tests matching `autopilot`, `review` or `split` pass.
- **One unexplained failure:** the first of 13 runs of the `delivery_flow` tests had one failure. Its name wasn't captured, so
  it may have been one of the throwaway tests. The other 12 runs passed.
- `scripts/proof.py` results for the commit handed in are in the message of the empty commit on top of it, which has the same files.
- **Not accessible:** Council's own database, messages and settings, real Claude and Codex accounts, and real cloud reviews. The
  providers and GitHub were stand-ins, so real cloud behaviour is unproven. No T568 or T569 branch exists on GitHub; both were judged from the
  task text alone.
- **Assumption:** the task mentions a reserved path but names none. This file is the only one added.
