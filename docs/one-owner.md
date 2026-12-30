# One owner per deliverable

How a request becomes an approved change with as few handovers as possible. The rules are enforced in
code and in the database (`projects/delivery.rs`, `parts.rs`, `pause.rs`, `autopilot.rs`,
`publication.rs`). Prompts only explain them.

## For the user

**Settings → Workers → One owner** is on by default. Off, new work goes the older way: one worker per
task and a review after each finished turn. Work already under way finishes the way it began.

**Deliverables**, at the top of a project's Workspace, has one card for each thing you asked for: the
owner, the stage, what blocks it and who acts next. Open a card for the branch and commit, the last
verified step, open findings, checks and measured times. The times stay on this computer.

| Stage | What is proven |
| --- | --- |
| Queued, Requested, Running | Waiting, start sent but not confirmed, or working |
| Tested | A test or proof passed on the current commit |
| Waiting for review, Under review | The owner handed in an exact commit |
| Changes requested | Numbered findings are open (F1, F2...) |
| Ready for pull request, Reviewed, on hold | Every required review passed that commit |

**Who may review**: Settings → Model routing → Review providers. *Claude only* holds for automatic and
manual reviews, replacements, retries and restarts. A project can narrow the general setting, never
widen it. Without a permitted account the card says so and waits. Nothing falls back.
Installing this version doesn't choose for you: without a choice any provider may review.

**Pause project** starts nothing new and sends nothing: no worker, message, review, retry, reminder or
pull request. Local workers stop with their files in place. Council can't stop cloud tasks, so the
notice lists those that may still run, and keeps what they push. Open approvals stay open, and a worker
that gets its answer meanwhile stops until the resume. A launch or a publication that is under way stops
before its next step and goes on after the resume. One request that is already on its way to GitHub or a
provider can still arrive. A `cleared` label that arrives this way is taken off again. The plan board and its
issues stay as they are, except for what you change yourself: the coordinator's tools refuse to change them. Only your own click opens a pull
request in a paused project. **Resume**
reads branches and verdicts again before anything starts. In Remote there is no button: ask the
coordinator to pause. Paired devices can read the
deliverables, for the feature list.

## What Council enforces

1. **One owner, one branch.** The owner designs, builds, corrects and hands in. It can add files within
   its approved scope while running (`expand_files`). Outside it, the coordinator decides. A file that
   another worker holds is refused.
2. **Parts are the exception.** A second worker needs an owner to integrate it, an output, a reason to
   run in parallel, and files the owner doesn't write. A part gets no review or pull request of its own.
   It is finished when its commit is in the owner's branch. A handover that fails stays open and is
   tried again. The owner isn't finished or published while a part is open, also one that was added during
   its review. Work that has its pull request takes no new parts.
3. **One request, one worker.** `spawn_worker` claims the request before it starts anything, so a
   repeated call finds the first worker, also when a restart stopped it. To start over, mark that one
   done first.
4. **Only finished work is reviewed.** The owner names the exact commit (`ready_for_review`, or
   `COUNCIL_READY: <sha>` as its last line). Other pushes are checkpoints. Council asks at most three
   times, then tells the coordinator.
5. **One whole review, then rechecks.** The first review lists every blocker with steps and an
   acceptance test. Critical work gets a whole review from each of two accounts, and the owner gets both
   lists at once, also when the second one had to wait. A recheck may fail only for an open finding, something a correction broke, or a safety,
   permission, data or publication fault. Anything else goes to the parking lot once.
6. **A failure stands.** It takes the same reviewer at that commit, or a review of a new commit, to
   settle it. A pass must name each open finding as resolved. A failure must name what it is about: a cloud
   reviewer's plain words become a finding, and the owner also gets the reviewers' own words. A missing, blocked, stale or late verdict
   unlocks nothing, and findings in a late failure are kept.
7. **Letting files go finishes nothing.** Assignment, session, files, review and publication are
   separate states. A lost cloud task is shown as *may still be running*, never as stopped.
8. **A late correction goes back to its owner.** A message from you or the coordinator opens a finished
   cloud worker again, in the same session and on the same branch. Its pull request
   loses `cleared` first, and if Council can't confirm that, nothing is sent. The new commit is reviewed
   and finished as before, and work that waits for it waits again. An answer without a new commit
   finishes it too, but doesn't clear the pull request again. It stays finished when its pull request is merged, its branch
   is gone, another worker now holds its files, or it was a part or a reviewer. Then start a
   replacement, with `start_from_branch` if the branch still has work that isn't merged.
9. **Evidence names its commit.** For work on this computer, a check of another branch or tree is refused.
   Council can't verify the commit that a cloud worker names. Packaging is kept apart from tests.

## Before and after

`delivery_flow_tests::the_same_feature_takes_fewer_workers…` builds one feature across three areas, with one
real fault, on both paths. The reviewers, their pace and the fault are the same. Counts are exact. The
seconds come from scripted workers and only compare the two paths.

| | Before | One owner |
| --- | --- | --- |
| Workers that write | 4 (three areas and one to combine them) | 1 |
| Sessions launched | 9 | 3 |
| Reviews, of which whole | 5, 5 | 2, 1 |
| Correction rounds | 1 | 1 |
| Time to approved | 8.9 s | 5.5 s |
| Time waiting for reviews | 2.6 s | 1.0 s |

Real savings depend on how often work was split before. The cards record them from now on, and there are
no comparable records from before. One owner can also be slower when a request really has large,
separate parts. That is what parts are for.

## Existing projects, recovery and rollback

- **Upgrade** adds nine tables and changes none. Existing workers, reviews, holds, decisions and
  settings stay as they are, and work that already runs isn't enrolled.
- **Restart, lost context or a replaced session**: the worker's instructions are built again from the
  saved record, with its criteria, your answers, open findings, commit, checks and next step.
- **A start that was cut off** counts as made for 10 minutes, or until Council restarts. Then it may be asked for again.
- **Something is stuck**: read *who acts next* on the card. The coordinator can restart the worker, add
  files, settle a part (`settle_part`) or close the work. None of these removes a finding.
- **Turn it off** in Settings. To go back to an older version, resume paused projects first: it doesn't
  know about pauses and would start their work. It ignores the new tables. Enrolled work then goes the
  older way, without finding numbers or *Review providers*. Installing this version again finds the
  records as they were.

## Baseline and plan

A normal feature: the coordinator split a request into tasks by area, each with its own branch, review
and pull request, and one more worker combined them. Every finished turn with a commit counted as ready,
so checkpoints were reviewed. Each round was a whole review, so it could find something new each time.

An interrupted critical review: claims per commit and step, replacement of lost reviewers, the watch on
silent web sessions, late verdicts and quiet reservations already worked and are used as they were. What
was missing: another reviewer's pass could hide a failure, corrections started before the second verdict,
a queued replacement could start after a valid verdict, and nothing recorded what a finding was or
whether it was corrected.

So the lifecycle stays in `autopilot`, which now asks the saved record. There is no second scheduler, and
the queue contract (`optimization/work_queue.rs`) is unchanged.

## Limits

- Council can't see whether a cloud task has stopped, and can't stop one.
- Whether a review is thorough is up to the reviewer. Council checks the form, the commit and the findings.
- The scenarios use scripted providers and real temporary databases, not real accounts.
