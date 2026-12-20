# Instruction recovery fixtures

Offline SQLite regressions for joining T222's instruction store
(`59700dda`, `optimization/instruction_revision.rs`) to the host outbox
(`cdc50930`). They cover T304 blockers 1 to 3.

    python3 scripts/verification/instruction-recovery/check.py

Needs Python 3.12 and both commits in the local repository. Nothing is fetched,
built or sent, and no Council database is opened. The default run passes when
`Current` fails exactly the expected requirements and `Candidate` meets all of
them. `--definitions current` or `--definitions candidate` shows one side as plain
test output.

`definitions.py` extracts the migrations, queue statements and T222 statements
from git. Python mirrors the Rust branches that pick a statement, so this proves
the state machine, not a Rust implementation. `Candidate` overrides only what is
listed below.

## What fails, and why

**Blocker 1 is a counterexample, not a defect in T222's design.** T222 specifies an
identity fixed at assignment and kept through every reconnect. `Current` ignores
that and passes the live `threads.generation`, to show what a naive join would do.
The risk is real because the host does not keep the original generation: a
reconnect overwrites `optimization_dispatch.generation`.

`test_each_attempt_is_a_distinct_identity` is narrower. With the `Current` driver it
reads `optimization_dispatch.generation` directly, not `Current.target`. It shows
only that the column has the same value for two attempts.

**Blockers 2 and 3 come from the pinned definitions.** The host statuses and T222
phases disagree whichever identity is used. The check proves this with
`RetainedIdentity`, which keeps the assignment-time identity but leaves the pinned
statuses and phases alone: blocker 1 passes, and 2 and 3 fail as before.

| Blocker | Host head | T222 head | Result |
| --- | --- | --- | --- |
| 1. Naive live generation, after a reconnect | old row | old row, under a generation that is no longer live | Nothing is sent. A new revision does not retire the old one, and delivered requirements disappear. |
| 2. Busy or failed spawn | rejected row, still open | next row | Each queue waits for the other. Recovery requeues a row T222 will never send. |
| 3. Acknowledged without resending | next row | acknowledged row, still `uncertain` | Every later row is blocked. |

## Compatible transitions

Each row changes both tables in one `IMMEDIATE` transaction. If either side does
not change exactly one row, roll back. Decide per message, by whether an
`optimization_instructions` row exists, not by the heartbeat setting.

| Event | Host status | T222 phase |
| --- | --- | --- |
| Publish | `cloud_queued` or `cloud_pending` | `unsent` |
| Begin send | `cloud_sending` | `in_flight` |
| Pause or restart before sending | `cloud_pending` | `unsent` |
| Owner sends a pending row | `cloud_queued` | `unsent`, otherwise refuse |
| Delivered | `cloud_sent` | `delivered` |
| Busy, or spawn failed | **`cloud_not_delivered`** | `not_delivered` |
| Dropped, stopped, or restart while sending | `cloud_uncertain` | `uncertain` |
| Acknowledge without resending | `cloud_acknowledged` | **`acknowledged`** |

Messages without an instruction row keep today's statuses and retries.

1. **Identity.** This is one way to keep the assignment-time identity T222
   specifies. Set T222's `generation` to `optimization_dispatch.attempt` and
   `assignment` to `optimization_dispatch.revision`. Never use either
   `generation` column for this. Both change on reconnect. The live lookup also
   requires the queue row's attempt, owner and revision to match. Keep the
   `threads.generation` check in `cloud_transition`: it fences old monitors, which
   is a separate job.

   A direct launch has no dispatch row. On its first instruction, store a random
   `direct:` assignment with attempt 0 and the account in
   `optimization_direct_identity`, and never recompute it. Don't add a fake
   dispatch row, because completion and review code join that table to the queue.
2. **Non-delivery.** `cloud_not_delivered` stays out of `CLOUD_OPEN`, so the
   existing head, pause and transition SQL already skips it. No `cloud_retry`, no
   requeue and no recovery button. A retry is a new message with a new ID, and a
   higher revision if keyed. It goes to the back of the queue.

   `send_with` needs a matching change. Today, if the send ID already has a
   `cloud_*` receipt for the same session, account and environment, it returns
   success without sending. With `cloud_not_delivered` that would report success for
   a message that never arrived. A retry with the same send ID must instead return
   an explicit error: not delivered, send again with a new send ID. **Not modelled.**

   After a busy rejection, pause the remaining rows instead of draining. Otherwise
   one busy provider would close every waiting message in turn. `run_cloud` keeps
   draining after both `Done` and `Busy` today, so it must change too. **The loop is
   not modelled.**
3. **Acknowledged.** Reachable only from `uncertain`, and final. Later evidence
   cannot turn it into `delivered`. It is outside T222's open phases, so the queue
   moves on, but `requirements` still fails until a higher revision is delivered.

   The new phase changes a `CHECK`. `CREATE TABLE IF NOT EXISTS` will not widen it,
   so it must ship before any database first runs T222's `init`.

## Simulation limits

- `send_with` and its send ID receipts. The retry test covers item IDs in the two
  tables, not what the caller is told.
- The `run_cloud` loop: draining, retry counts, timers and wakeups. The driver takes
  one step per call, and the pause after a busy rejection is a rule in the driver.
  `test_unmodelled_rust_branches` only checks that the pinned source still reads as
  described here for this and `send_with`.
- T304 blockers 4 to 6. `cloud_superseded`, used here to close host rows that T222
  retires, is a placeholder name.
- `cloud_failed`, where the turn started and then failed. Its T222 phase is undecided.
- Moving a local worker to another account and back. The account matches again, but
  the session is new. Cloud rows are still refused by the host's session check.
- Claude web and local sends, Rust code, UI labels and power loss.
