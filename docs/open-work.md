# Open work

As of December 27, 2026, at v0.1.69 (`59d2169`). Nobody is working on this list. How things work and what was
learned is in [project-notes.md](project-notes.md).

## Never tried for real

The proof uses stand-ins for GitHub, Claude and Codex. Check the first real case of each after installing v0.1.69:

- A silent Claude web session being replaced, and its check-ins being read (v0.1.66). Sessions started before that version
  were never told to check in, so one in a very long step can be replaced after about 90 minutes.
- A review by a Claude web session (v0.1.62), and the replacement of a lost Codex review (v0.1.64).
- `cleared` being added and taken off (v0.1.65), and the merge robot upkeep (v0.1.68).
- Council opening pull requests by itself, and going on after a real network drop (v0.1.67).
- Player reports (v0.1.68). It is off until it is turned on in a project's settings, and covers only issues filed after that.
- The Optimization page on a large real database (v0.1.68).
- A chat that Council resumed, opened in the ChatGPT app (v0.1.69). Finished workers' chats that are never resumed keep
  failing there.

## Unfinished

- **Codex environment for reviewers.** The proof runs in Docker under conditions copied from Codex, but hasn't passed on Codex's own
  machine. Next: with the latest `main` in the environment's setup chat, run `--setup` and `--check`, publish the
  environment once `--check` passes, and enter its ID in the project's settings ([steps](proof.md#containers-that-cant-run-it)).
  Unknown until then: whether a new task still has the image, and whether the internet setting reaches Docker Hub.
- **Why Codex launchers exit with code 1.** Streams of cloud reviews drop and the cause is unknown. Council keeps nothing that
  launcher printed, on purpose. It records when and in which of its own fixed categories a stream was lost, and replaces the review.
- **A "passed" check on GitHub for cloud proofs.** Not started, and not decided. It needs a GitHub App with write access to
  checks and commit statuses, plus key storage, sign-in, posting and proof intake in Council. Local workers run as the user, so they
  must not reach the key. Each merge makes a commit that needs its own proof.
- **A Rust test of lost connections fails now and then**, seen on December 28 on the Rust code of `afa015e`.
  `projects::autopilot_failure_tests::a_worker_that_is_about_to_go_on_gets_no_second_message` stops at
  `autopilot_failure_tests.rs:746`, because a dropped connection was also recorded as a `crash:`. The proof runs it in
  two checks, "Rust, coordinator and worker, and device tests" and "Orchestration without the desktop". It failed in
  both in one proof and passed in both in the next, on the same commit. Alone it passed 5 of 5 times; 8 copies at a
  time failed 20 of 240. The cause isn't known yet, nor whether Council itself can do this outside the test.
- **Combined recovery tests.** Nine extra tests of lost connections, restarts and reviewers passed on PR 92 with two
  updated expectations. They were left out of `main` to avoid another proof run.

### Open pull requests

| Pull requests | What they are |
|---|---|
| [129](https://github.com/Indenex-Studio/council/pull/129) | Compares the two Rust test suites and checks that both ran in full. Opened December 27, not reviewed for these notes |
| [126](https://github.com/Indenex-Studio/council/pull/126) | A smoke test of opening a pull request. Its title calls it test-only |
| [46 to 59](https://github.com/Indenex-Studio/council/pulls) | Offline tests for the verification environment, from December 21. They predate the proof, so each needs the latest `main`, a proof and a review, or closing |
| [5](https://github.com/Indenex-Studio/council/pull/5), [7](https://github.com/Indenex-Studio/council/pull/7) | Drafts from December 20. Not compared with later work yet. Do that before closing them |

## Known gaps

Small, and none blocked a release. They come from reviews of the pull requests. Those that name a function were checked
again in the code of v0.1.69. The others are as reported.

**Launches and the queue**

- A leftover `refs/heads/<base>.lock` in the launcher checkout isn't removed (`clear_stale_locks` in `projects/cloud.rs`), so launches
  would retry and then fail. It takes a crash in the middle of a checkout.
- When a refused launch can't return to the queue, `requeue_refused` tries again on every pass without a limit. The coordinator is
  told once. The same function reads all threads each time.
- A web session whose branch was never read keeps its slot and files, and nobody is told.
- After an update, a session that only checked in while Council was closed can lose its file reservation once. The cost is a merge
  conflict.
- A local worker's CLI still starts when Stop arrives during its launch, and is ended right after (`run` in `projects/worker.rs`).
- Clearing a project's GitHub repository after a branch was reserved holds that worker without saying so.

**Reviews and pull requests**

- An unknown GitHub error such as HTTP 500 while a pull request is opened makes the review stale. `autopilot::may_pass` knows
  only 502, 503, 504 and wording about time limits, connections and rate limits.
- `orphan_reviewer` could adopt a reviewer that another pass is still starting. The window is tiny. Ignoring threads
  newer than a live claim would close it.
- A pass that looks while another saves its "go on" message takes a lost connection for a crash. The cause, a fix and a test are in
  [reconnect-race.md](reconnect-race.md). Until then a proof can fail for it now and then.
- If retiring a silent reviewer keeps failing, the work it reviewed waits without a word.
- A Codex worker (not a reviewer) whose stream was lost isn't reviewed by itself, because its task may still run.
- When GitHub was away while the label had to come off, the closing note is missing if the pull request had moved on, closed or merged by then.
- A pull request that the merge robot upkeep reported can be reported again whenever a timed check on it ends.

**Coordinators and accounts**

- A coordinator at its usage limit waits for the reset, because its session can't move.
- Track records don't rank accounts, only models and efforts.
- `Choice::check` looks models up case-sensitively, so an ID typed in capitals misses its catalog entry.

**Proof and documents**

- Conflict markers in `Cargo.lock`, or a dependency that doesn't exist, make `proof.py --check` blame the container (exit code 2)
  instead of the commit. It never counts as a pass.
- In [cli-notes.md](cli-notes.md), "(below)" in the `--model` row points to nothing.

**Local load**

- Worker builds with make, cmake or dotnet use all cores, though at low priority. Only cargo is limited. If the desktop still
  stutters, the next step is a CPU limit on Council's container.

## Possible cleanup

- `optimization/bridge.rs` and its neighbours (snapshot, routing, metrics and scheduling simulation) feed no page since PR 119.
- Reviewers could be given an explicit "ready for review" signal from local workers, instead of taking any idle, committed turn as
  finished.
