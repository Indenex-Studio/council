# Autonomous orchestration: failure coverage and measured baseline

Workstream A of the autonomous orchestration brief. Everything here runs on top of the
autonomous handoffs from PR #12 (`projects/autopilot.rs`), with real worker processes (the fake
Claude CLI `src-tauri/tests/fakes/fake_lifecycle_claude.py`), real Git worktrees, the real MCP
`spawn_worker` and `record_review` tools and the real queue. The tests live in
`src-tauri/src/projects/autopilot_failure_tests.rs`.

Every scenario runs with `auto_approve = "all"` (Everything) and checks at the end that it is
still exactly `"all"`.

## Failure scenarios

| Test | What happens | What it proves |
|---|---|---|
| `a_worker_that_crashes_mid_turn_is_resumed_by_itself_then_finishes` | The worker process dies mid-turn, leaving partial, uncommitted work. | No review, no done for the crashed turn; its dependent stays queued. Council resumes it once by itself after a short backoff (heartbeat passes run throughout and add no second resume); the resumed work is reviewed once at its new head, done, and its dependent finishes. Exactly two CLI launches, no escalation. |
| `a_worker_that_keeps_crashing_is_resumed_a_bounded_number_of_times_then_escalates_once` | Every turn of the worker crashes, including resumes. | Automatic resumes up to the planner's retry budget (one under the default profile, never more than `CRASH_RESUMES` per commit), no refused start, one escalation note, no review, dependent stays queued; later reconcile passes change nothing. |
| `uncommitted_work_is_committed_once_before_review` | The turn ends with the work uncommitted. | One commit request, then one review of the committed head (never the dirty tree). |
| `everything_answers_a_workers_approval_without_waiting_for_anyone` | The worker asks permission for a Bash command mid-turn. | Everything answers "allow" by itself, nothing waits for the user, the work is reviewed and done. |
| `a_silent_reviewer_is_reminded_then_replaced_by_another_account` | A reviewer ends its turn (and its reminder turn) with no verdict. | One reminder, then one replacement on a different account (never the author's while another is free); no third reviewer. |
| `a_reviewer_that_crashes_is_replaced_on_the_next_reconcile` | The reviewer process dies mid-turn. | Nothing happens until a heartbeat reconcile pass; then one replacement on another account, and the work is done. |
| `a_stalled_worker_holds_only_its_own_dependents` | One worker hangs (no progress). Two slots. | Independent work and its dependent are reviewed and done while it hangs; only the stalled worker's dependent waits; the stall finding fires; once it resumes, everything finishes with one review each. |
| `repeated_failures_escalate_once_and_keep_dependents_held` | Every review fails. | Exactly `DEFAULT_CORRECTIONS` (2) corrections, three reviews, one escalation, one note to the user, no done, dependent never starts, and extra reconcile passes change nothing. |
| `local_only_project_releases_dependents_of_queued_work` | Queued work in a project with no GitHub repository (gap 1, fixed). | The reviewed prerequisite completes on local evidence and its dependent starts, is reviewed and is done. |

The PR #12 milestone test (`autopilot_tests::milestone_review_correction_release_and_restart`)
still covers the restart and the correction loop on the happy path.

## Baseline

`baseline_throughput_and_handoff_latency`: 6 independent tasks and 3 dependent tasks (each on one
of the first three), each declaring its own files; the Parser's first review fails. Two reviewer
accounts, `max_workers = 3`. The whole graph is submitted first, then the slots open. Heartbeat
reconcile is off so the numbers measure the event-driven path alone. Five runs on a 4-core cloud
container (debug build):

| Metric | Runs | Typical |
|---|---|---|
| Completion time (makespan) | 8.5, 8.7, 8.8, 9.2, 9.3 s | ~8.9 s |
| Slot utilization (running local workers / limit, time-weighted) | 0.23 to 0.28 | ~25% |
| Peak running workers | 2 to 3 | |
| Time with a free slot while ready work waited | 1.7 to 2.5 s | ~2.0 s (~22% of the run) |
| Handoff latency: prerequisite done → dependent starts | mean 0.34 to 0.47 s, max 0.53 to 0.74 s | ~0.4 s |
| Review start latency: worker's turn ends → its reviewer exists | mean 2.1 to 2.2 s, max 3.2 to 3.6 s | ~2.2 s |
| Pass verdict → worker done | mean 0.48 to 0.54 s, max 0.64 to 0.87 s | ~0.5 s |
| Reviews started / needed | 10 / 10 | no duplicates |
| CLI launches / needed | 19 / 19 | no duplicates, no retries |
| Peak RSS of the Council process (test binary) | 51 to 53 MiB | |

The fake CLI turns take about 0.1 s, so nearly all of the 8.9 s is Council's own overhead
between steps. Run it with
`COUNCIL_BASELINE_OUT=/tmp/baseline.json cargo test --lib projects::autopilot_failure_tests::baseline`
to get the numbers as JSON.

### Where the time goes

With temporary timing around `coordinator::on_status` (not committed), one run spent 9.3 s inside
the status supervisor across 69 status changes, against a ~9 s makespan. The supervisor processes
every status change in one sequential loop, and each worker's working→idle change takes 0.4 to
0.9 s there (the autonomous handoff runs inline: review start, `mark_done` with its stop
confirmation, the queue drain). So the supervisor is busy for essentially the whole run, and every
other handoff queues behind it. That explains the ~2.2 s review start latency and the low slot
utilization. It is the first thing Workstream E (throughput) should take on.

### Re-measured after #12 merged (December 2026)

Two things changed the picture above.

- **The status loop is no longer the bottleneck.** The final revision of #12 (merged with this
  baseline) runs each autonomous handoff in its own task instead of inside `on_status`, so the
  0.4 to 0.9 s handoffs no longer queue behind each other. What remains in the loop per finished
  turn is the release drain and the knowledge entry (about 20 to 130 ms each through the wrapper
  described next, less with plain git).
- **Most of the 8.9 s was the cloud container's git wrapper.** The cloud containers these numbers
  came from put a guard script in front of `git` on `PATH` that copies the index for every read.
  One run makes about 1,500 git calls (about 165 per task), so the wrapper alone added seconds.
  Measure with plain git, for example
  `env PATH=$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin cargo test --lib projects::autopilot_failure_tests::baseline`.

Same scenario, plain git, 4-core cloud container, debug build:

| Metric | main after #24 | with the held-correction fix |
|---|---|---|
| Completion time (makespan) | 1.55 to 1.79 s, ~1.67 s | 1.49 to 1.90 s, ~1.69 s |
| Slot utilization | 0.61 to 0.66 | 0.59 to 0.69 |
| Review start latency (mean) | 62 to 80 ms | 68 to 82 ms |
| Prerequisite done → dependent starts (mean) | 77 to 113 ms | 59 to 148 ms |
| Runs that stalled until the heartbeat | 4 of 16 | 0 of 35 |

With plain git a fake turn is about 0.1 s and the critical path (Parser, failed review,
correction, second review, done, CLI, review, done) is seven turns, so about 1 s of the 1.7 s is
the workers themselves. Moving the drain or the knowledge entry off the loop, or marking the
reviewer done in parallel with the worker's next step, did not shorten the makespan measurably and
added slot contention, so those changes were not kept.

**The stall.** In about a quarter of runs, the Parser never got its correction and the CLI never
started. A correction starts the worker's next turn, and the planner refuses it while every slot is
busy (`dispatch::Held`). Autopilot released its claim and only the 30 s heartbeat reconcile would
try again, so in Council each occurrence cost about 30 s. Now a handoff message (commit request,
correction or reviewer reminder) that the planner refuses only for lack of a slot
(`parallel_limit`) remembers its thread, and the next local slot release advances it again. If a
slot freed between the refusal and that note, it retries once straight away. Other refusals keep
the heartbeat path. `a_correction_held_by_a_full_pool_is_sent_when_a_slot_frees` reproduces it with
the heartbeat off: it fails 2 of 3 runs without the fix and passed 13 of 13 with it.

Running workers seemed to exceed `max_workers` briefly (peak 4 or 5 of 3, `over_limit_ms` 60 to
160). Most of that was the sampler: a new thread (a reviewer, say) reads `starting` from creation
until its admission check queues it, and was counted as running. The sampler now counts a
`starting` or `working` thread only once it has a registered process; with that, 10 runs showed
`over_limit_ms` 0. The real bypass is gap 5 below.

## Gaps found

1. **Fixed: queued work in a project without a GitHub repository never released its dependents.**
   Work started by the queue (rather than immediately on spawn) was marked done by the autopilot,
   but `optimization::completion::verify` asked the publication gate for proof once a review item
   existed, and that gate needs `github_repo` and a matching `origin` remote. Without them the
   queue never recorded a result, `completion::satisfied` stayed false, and dependents stayed
   `queued` ("dependencies") forever with no note to anyone. A local worker in a project with no
   GitHub repository now proves completion with `projects::local_completion_gate`: the same
   review, independence, critical and visual sign-off evidence for the current head, a worker
   branch and a clean worktree, without the publication destination checks. Projects with a
   GitHub repository, and cloud work, still need the full publication gate.
2. **Fixed: a spawn into a busy pool could fail outright.** In about 1 of 6 runs where tasks
   were spawned while others were finishing, `spawn_worker` returned `Planner held worker …
   parallel_limit` instead of queueing the task, and a task the queue picked could end `failed`
   the same way, never retried. Corrections, reminders and reviewer starts run outside the queue
   lock and could take the slot between the hold check and registration. A capacity hold at
   registration is now a typed `dispatch::Held` error: a new worker is queued (with a `Queued:`
   note) instead of failed, and a worker the queue picked keeps its place (its reservation goes
   back as `NeverLaunched`). Both start exactly once when the slot frees. See
   `a_spawn_that_loses_its_slot_…` and `a_queued_worker_that_loses_its_slot_…` in
   `projects/autopilot_failure_tests.rs`.
3. **Fixed: a crashed worker was not resumed by itself.** With autonomous handoffs on, a
   crashed local edit worker is resumed by itself after a backoff (15 s, then 30 s), within the
   planner's retry budget (`max_retries`: 1 for balanced/performance, 2 for quality, 0 for
   conservation), `max_workers`, and a hard cap of `CRASH_RESUMES` (2) per commit and
   `CRASH_RESUMES_TOTAL` (6) in all; then Council escalates once. Only a CLI that started (has a
   session) and failed in the last 10 minutes counts: launch and queue failures, and failures
   from before a restart, stay with the coordinator and the user. See `autopilot::resume_crashed`.
4. **A crashed reviewer is only noticed by the heartbeat reconcile**, every 30 s in Council, not
   by its status change.
5. **Fixed: running workers could exceed `max_workers`.** Council's own turns (a commit request,
   a correction, a crash resume, a reviewer's reminder or resume) started an idle worker's turn
   without the `max_workers` check whenever the planner didn't apply (no task facts or routing
   policy), and an idle worker's turn only counted as running once its loop read the message.
   Now such a turn takes a slot first (`autopilot::take_slot`, checked under the worker registry
   lock, like queue registration). When every slot is busy it waits, oldest first, and counts as
   reserved: new local work (reviewers included) waits behind it and cloud overflow sees the pool
   as full. The next slot release or heartbeat runs it before the queue starts anything new. A
   granted slot stays reserved until the turn has started, and a local worker's turn counts as
   `starting` from the handoff. See `a_correction_waits_for_a_slot_and_goes_ahead_of_new_work`.
   Messages from the user or the coordinator are not held, only counted.
