# Durable instructions to local workers

`src-tauri/src/projects/instructions.rs`. Workstream D of the autonomous orchestration brief.

## The gap

`message_worker` wrote a coordinator message straight to the local CLI's stdin and marked the
timeline item `sent` once the write succeeded. A CLI that was mid-turn queues the message and reads
it later. If the process crashed, was stopped, or Council closed first, the message was gone. The
timeline still said `sent`. Nothing retried it, and nothing could tell a stale direction from a
current one.

## What happens now

Every coordinator message to a local worker becomes a row in `worker_instructions` before any
handoff. Cloud workers keep their existing durable FIFO and are not enrolled.

| Phase | Meaning | Next |
| --- | --- | --- |
| `pending` | Recorded, not yet handed over (or waiting for a retry) | `handed` when due |
| `handed` | Given to the CLI for one attempt; claimed atomically, once | `consumed`, or back to `pending` |
| `consumed` | The worker read it: Claude echoed it (`--replay-user-messages`, matched by a marker), or Codex accepted the exact `turn/start` or `turn/steer` request that carried it | final |
| `superseded` | A newer message with the same `key` replaced it, or its `for_commit` went stale | final |
| `cancelled` | The worker is done or can't take instructions | final |
| `failed` | Not read after `max_attempts` (3); the coordinator gets one note | final |

* **Restarts and crashes.** At startup, on every heartbeat tick and when a local process ends,
  `reconcile` finds `handed` rows whose process is gone and queues them again with exponential
  backoff (30 s, 60 s, ... up to 10 min). The redelivered text says it is a redelivery, so a
  worker that had already acted on it can skip the work.
* **Who starts the worker.** A message sent now starts a stopped worker, as before. Background
  redelivery never restarts a worker that was stopped (by the user, or by Council closing with
  "Resume after restart" off). It waits until the worker runs again. After a crash (`failed`) it
  restarts the worker, within the local worker limit.
* **Idempotency.** The same `request_id`, or the identical text still outstanding, returns the
  existing instruction instead of queueing a second copy.
* **Supersession.** `key` names a topic. A newer message with the same key retires older ones the
  worker has not read. `for_commit` pins a message to a commit. It is dropped if the worker's
  branch has moved on before delivery.
* **Order.** Instructions go to a worker oldest first, one handoff at a time per worker.
* **Timeline.** The timeline shows the plain message. Only the CLI receives the
  `[instruction ins-…]` marker.

Approval settings, including Everything (`auto_approve = "all"`), are untouched.

## For other modules

`instructions::issue(st, sink, thread, &Request { sender: "Council", text, key, request_id,
for_commit, .. })` gives any Council-originated direction the same guarantees. Autonomous
handoffs (PR #12) can send correction findings with `key: "review"` and `for_commit: <reviewed
SHA>`, so an older correction never reaches a worker that has already moved on.

## Tests

```sh
cargo test --lib projects::instructions
```

The end-to-end test uses `tests/fakes/fake_instruction_claude.py`, a fake CLI that echoes what it
reads and can die before reading one message. It covers a crash and retry, a replayed tool call,
Council closing with a message unread, a stopped worker that is not restarted, delivery after
resume, FIFO order and keyed supersession. The worker reads each instruction exactly once.
