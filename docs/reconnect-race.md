# A lost connection taken for a crash

Open, for a pull request of its own. Found while proving the interface baseline (#131). Nothing in that branch changes the
app: the fix and its test are in [reconnect-race.patch](reconnect-race.patch), made against `afa015e`.

## What happens

`autopilot::advance` looks at a worker whose turn a lost connection cut off. It asks two things, one after the other:

1. `net::message_under_way`: is the thread's newest item a message sent since the failure?
2. `net::cut_off`: is the thread's newest item the lost connection's error?

Between the two, another pass for the same worker can save its message (`GO_ON`):

| Pass A | Pass B |
|---|---|
| 1. The newest item is the error, so no message is under way | |
| | `reconnect` → `send` saves `GO_ON`. The thread still says "failed" |
| 2. The newest item is the message, so there was no drop | |
| Goes on as for any failed worker: `resume_crashed` records `crash:<time>` | The message arrives and the worker goes on |

Passes run at the same moment when the connection comes back: one per waiting thread, the heartbeat's and those on status events.

**What it does.** The drop is on record as a crash. `resume_crashed` checks for a message again before it sends, so a second
message was not seen. From the code, and not tried: a reviewer in that gap reaches `reviewer_finished` as failed, so its
review could go to somebody else although it is about to go on.

**How often.** `a_worker_that_is_about_to_go_on_gets_no_second_message` asserts that there is no `crash:` step. With 8 copies at once
on 4 cores it failed 39 of 400 runs, and once in a full proof of unchanged `main`, at `autopilot_failure_tests.rs:746`. So the proof
can fail for this until the fix lands, whatever the change under review.

## The fix

Ask in the other order. A message is only ever added. If it hides the drop from the first question, the second one sees it. If it
comes after both, the drop was seen, and `reconnect` already claims its step so that only one pass sends. With the two reads swapped
the test above passed 400 of 400 runs under the same load.

## The test

`a_message_saved_while_a_pass_looks_never_turns_a_drop_into_a_crash`, in `autopilot_failure_tests.rs`:

- One worker is cut off, and the connection is known to be away, so a pass sends nothing itself. No process is started after that.
- 400 rounds: a pass looks while another thread saves the message. Each round saves a little later, from the start of the look to
  its end, measured on that computer. After each round the message and any `crash:` step are taken out again.
- No round may leave a `crash:` step.

Without the fix it failed 10 of 10 runs, with 25 to 117 crashes in the 400 rounds. With it, it passed 20 of 20, in 1 to 2 s. It needs no load and
doesn't wait for anything to happen by luck.

```bash
git apply docs/reconnect-race.patch
cd src-tauri && cargo test --lib a_message_saved_while_a_pass_looks
```
The numbers are from the test build of `scripts/orchestration-offline.py`. The follow-up removes this page and the patch.
