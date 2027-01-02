# Project notes

What the work of December 20 to 27, 2026 (v0.1.52 to v0.1.69) taught that isn't written down elsewhere. The notes
were checked against `main` at v0.1.69 (`59d2169`). What is still open is in [open-work.md](open-work.md). This
repository is public, so account details, the owner's own data and anything about private repositories are left out.

## Where to look first

| Question | Document |
|---|---|
| Rules for anything that starts, continues, reviews or publishes a worker | [keeping-work-moving.md](keeping-work-moving.md) |
| Where work runs, and why | [cloud-first.md](cloud-first.md), [cloud-launches.md](cloud-launches.md), [cloud-overflow.md](cloud-overflow.md) |
| Proving, reviewing and releasing a change | [proof.md](proof.md) |
| Model choice, reservations, reviews | [orchestration-contract.md](orchestration-contract.md), [orchestration-policy.md](orchestration-policy.md) |
| What the Claude and Codex CLIs do | [cli-notes.md](cli-notes.md) |
| Instructions to local workers | [durable-instructions.md](durable-instructions.md) |

## Decisions of the owner

- **Local is the last resort.** Work, reviews, builds and tests run in the cloud. Only work that needs a GPU, art
  software or hardware of this computer stays local. A coordinator may ask the owner to test something, but Council never
  starts a local test by itself.
- **Everything is never touched.** `auto_approve = "all"` survives updates, restarts, restore and sync. An unreadable
  value elsewhere in the settings doesn't reset it (`Settings::load_lenient`).
- **Council never merges.** It adds `cleared` after its own review, and the repository's automation merges.
- **No tests on GitHub.** GitHub builds and signs. The proof and an independent review decide.
- **Usage limits must not stop work.** Work and reviews may move to another account or provider. A requested effort is
  never dropped silently.
- **The owner is not sent to claude.ai** to find, check or stop a session, and isn't asked to clean up by hand. Council recovers by itself.
- **Two themes:** Paper (light) and Deep navy (dark). Older theme names still load and map to one of them.
- **Installing and restarting Council is the owner's.** Permission to merge or publish belongs to the project
  it was given in. New work has to get its own.

## Working on the code

- **Set up a container** with `python3 scripts/proof.py --setup`. The full proof takes about 5 minutes warm and 15 cold.
- **One proof, one `main`.** When something else merges first, the proof and the review have to be repeated. Agree on
  the order of merges, and hold the others from the version bump until the tag is pushed.
- **`git` can be slow in a cloud container,** because the one on `PATH` may be a wrapper. Measure with plain `/usr/bin/git`;
  the orchestration baseline makes about 1,500 calls.
- **A commit that fails with "signing server returned status 503"** is the container's commit signing, not the code. Run the test again.
- **`cargo test --test integration` rebuilds `target/debug/council` without the front end,** and its window then can't
  connect. To open the real app headless, copy the binary right after `npx tauri build --debug --no-bundle` and use
  `dbus-run-session` with `xvfb-run`.
- **`optimization/work_queue.rs` is pinned** by commit and blob in `scripts/orchestration-offline.py` and
  [queue-recovery.md](queue-recovery.md). The offline harness refuses to run when it changes without them.
- **New commands that only the desktop may call** go in `DESKTOP_ONLY` in `scripts/gen-remote-dispatch.py`.
- **Pages without the app:** `npx vite` serves them with sample data (`src/lib/dashboardMock.ts`, `src/lib/optimization/mock.ts`).
- **Everything in the repository is public:** commit messages, trailers, pull requests, and the summary commit of a Claude web
  review. Leave session links out of commits.

### Tests

- A flaky test fails the proof, so fix its cause. To find it, run the compiled test binary 5 to 12 times at once in a
  loop. The usual cause is an assertion made while background work (a fake launch, a claim, a status saved in two
  steps) is still settling.
- Many `AppState`s run in one test process. State that belongs to one app must not be a process-wide static.
- "has overflowed its stack" is not a flake. Return `projects::Boxed` futures from the hub functions instead of raising
  the stack. `RUST_MIN_STACK=1500000` shows how much room is left.
- In `rig(1, 1)` the reviewer holds the only slot, so "nothing happened" can pass for the wrong reason. Give such a test a
  free slot, and check that it fails without the fix.
- `Rig::review` matches `ready.PID` markers to reviewers by task text. A marker left by a dead reviewer is credited to the next one.
- Tests that need handoffs or cloud first off must say so: both are on by default.
- Codex can be tested for real without an account: install `@openai/codex` from npm and point it at a stand-in model server.
- To test the proof's Docker route in a Claude container, start `dockerd` as root and run the proof as an ordinary user
  in Docker's group, from a clone without `origin`.

### Reviews that found the same mistake again

- Lists of forbidden command options kept leaking (abbreviated long options, odd syntax). `routine::reader_only_reads`
  allows exact forms instead. The same held for hiding secrets in the CLIs' error output: for Codex cloud launches Council
  now keeps none of it. Failed local workers and Claude web launches still store a short excerpt.
- A failed launch is only safe to repeat when `cloud_phase` proves that the provider was never asked.
- A check on "the worker" has to be made again after every slow read: another turn may have started meanwhile (`same_turn`).

## Council's database

- **Never open the live `council.db` from a virtual machine that shares the disk**, not even read-only. Its locks don't
  reach the host. SQLite there takes itself for the only user and cuts `council.db-shm` short, and Council dies at a later
  write with SIGBUS. That is very likely what happened on December 24, 2026. In the reproduction, a read-only open crashed
  Council in 17 of 17 runs and lost nothing. A read-write open could also lose rows or damage the file.
- Since v0.1.60 Council holds the database locked (`store/guard.rs`), so an ordinary open is refused. To look inside while Council
  runs, use `file:...?immutable=1`, which misses the newest changes, or a backup. The file can be several GB, so check the
  free space before you copy it.
- To check a database after a crash, close Council, copy `council.db` and `council.db-wal` together without `-shm`, and
  run `PRAGMA integrity_check` on the copy. Never delete or move the `-wal` alone: it holds the newest rows, and
  the check still says `ok` without them.
- Inside Council, never open and close `council.db` as an ordinary file. Closing it silently drops the lock (POSIX locks).

## Why workers wait

Three separate limits apply:

| Limit | Default | Counts |
|---|---|---|
| `max_parallel` (planner, Balanced profile) | 3 | Workers of one project, local and cloud |
| `max_workers` ("Workers at once") | 3 | Local workers of all projects |
| `cloud_task_limit` | 12 | Codex cloud tasks per Codex account |

Raising one may only uncover the next. An active writer that declared no files reserves the whole project, and that conflict can
hide behind `parallel_limit`. "Queued: ..." in a worker's timeline is written once and goes stale; `waiting_for`
gives the current reason.

"Unverified or unavailable on account" is about [confirmed coverage](orchestration-contract.md#subscription-coverage) for
a model, not sign-in or usage. Since v0.1.62 ordinary work and reviews then start on the account's default model.

## What the providers don't offer

- **Claude web:** `claude -p MESSAGE --cloud ID` only queues a message. There is no supported way to read a session, ask whether it
  lives, or stop it. Council uses check-in commits instead, and deliberately no undocumented API.
- **Codex cloud:** no passive status and no stop. A follow-up refuses `--env` and `-m`. An empty `codex_cloud_env` means
  OpenAI's default environment, even when one exists for the repository.
- **Codex chats elsewhere:** Codex saves the name of a chat's permission profile, and `council` exists only in Council's sessions. Don't
  add `[permissions.council]` to a Codex `config.toml` as a workaround: without `default_permissions` Codex refuses to start.
- **Codex approvals:** Codex often offers no `decline`, so a refusal by Council sends `cancel`, which ends the whole turn.
- **GitHub:** only a GitHub App can create check runs. A push or label made with a workflow's own token starts no other
  workflows.

## Releasing

The steps are in [proof.md](proof.md#releases). What went wrong before:

- Run `npm ci` before `scripts/release.sh --bump`, or it can stop halfway.
- A cloud session may not be able to push a tag or edit a release. The tag then has to come from the owner's computer, and the release page
  keeps its default line. Put the notes in the version pull request too.
- `git tag -a` needs a name and email. Pass them for that one command instead of changing the settings.
- Tag and build take about 6 to 10 minutes. Each merge to `main` also publishes the `edge` prerelease, built
  with lighter optimization. Installed copies are never offered it, and `scripts/install.sh` refuses it because it isn't signed.

## What each version brought

| Version | Main changes |
|---|---|
| 0.1.52 to 0.1.54 | Autonomous handoffs, crash recovery, shared verification, routing by track record, dashboard, cloud first. 0.1.54 was the first of these to build |
| 0.1.55 | Reviews in the cloud, launch cap and cooldown, durable coordinator notes, lower priority for local work |
| 0.1.56, 0.1.57 | Finish line for Claude web work, archive for stale tasks, no local tests, idle coordinators noticed |
| 0.1.58 | Proof in cloud workers instead of GitHub CI |
| 0.1.59 | Generic `opus` means Opus 5.6. Finished web sessions free their slots |
| 0.1.60 | Reply times, database lock, receipts after lost connections |
| 0.1.61 | Leftover launches no longer hold the queue |
| 0.1.62 | Work and reviews move when usage runs low. Reviews on Claude web |
| 0.1.63 | Slow downloads, limits, crashes and lost Codex verdicts no longer stop work |
| 0.1.64 | Background steps survive a lost log. Lost reviews are replaced |
| 0.1.65 | Council adds `cleared` itself, also to older pull requests |
| 0.1.66 | Silent web workers are restarted. Worker numbers are links |
| 0.1.67 | Work continues after a connection drop. Pull requests open by themselves |
| 0.1.68 | Player reports, merge robot upkeep, rebuilt Optimization page |
| 0.1.69 | Codex chats open in other apps |
| 0.2.0 | Redesigned workspace: ten tabs, new themes, Studio, Review, Map, Timeline and Inbox. Safer Settings saves |
| 0.3.0 | One owner per deliverable, pausing, choice of review providers. Replies to a message, picture zoom, images in the project chat. Design Studio with plan board. Faster chats and proofs |

The background check on 0.1.63 could stop for good after an update: Council had restarted on a log pipe that nobody read any more,
and `eprintln!` panics on that. Log lines are safe since 0.1.64, but what Council writes there still can't be read
afterwards, so there are usually no logs to look at.
