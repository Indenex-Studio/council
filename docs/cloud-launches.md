# Resilient Codex cloud launches

Cloud work stays in the cloud. Local is a last resort for work that has no cloud path at all
(no GitHub repository, GPU or desktop-only software); nothing below moves work to this computer.

## Running-task cap and cooldown (`projects/cloud_capacity.rs`)

- A new Codex cloud task starts only while its account runs fewer than `cloud_task_limit`
  (Settings → Workers, default 12) Codex cloud tasks. Idle tasks have finished their turn and
  don't count. The rest wait in the queue.
- Codex reports its own concurrent-task limit only on stderr, with nothing on stdout. A launch
  whose CLI exits with an empty stdout created nothing, so it is safe to send again. Such a refusal
  puts the account in a cooldown (1, 2, 4 … 30 min, doubling per refusal in a row) and remembers
  the number of tasks that were running for 30 minutes, so the queue stops just under it. An
  accepted launch ends the cooldown and lets the limit rise again.
- The CLI's stderr is kept as a scrubbed excerpt (last three lines, credentials removed, at most
  300 characters) in the worker's error, so the real cause is visible. It is shown only when no
  task ID arrived.

## Refused launches go back to the cloud queue (`projects/cloud_rescue.rs`)

The refused worker fails with "Codex did not accept the cloud task: <reason>". The queue's next
pass puts it back as a fresh, unsent cloud launch of the same worker (same thread, branch, task
and dependencies, so dependents keep waiting on it), and it launches again once its account has
room. Workers that older builds failed with "No cloud task ID received" are treated the same way,
as long as nothing of them ever arrived from Codex (no reply, tool call or confirmed run).

## Work that can't push

Codex cloud environments often can't push to GitHub. Every cloud brief, push request and cloud
correction tells the task to end its reply with its commits as `git format-patch` output between
`COUNCIL-PATCH-BEGIN` and `COUNCIL-PATCH-END` when it can't push. With autonomous handoffs on,
Council applies that patch here (`git am --3way` in a throwaway worktree, hooks off) on the base
on GitHub, or on the reviewed head for a correction, and pushes the branch without forcing. Each
patch is applied once. A finished turn with no branch and no patch gets one push request, then an
escalation.

## Corrections and routing

A correction resumes the worker on its route. When policy routing now blocks that route and the
work isn't critical, Council records `routing_fallback` on the task (routing then ignores
`task_kind`, `risk`, `complexity` and `context_tokens`, as a reviewer launch without task facts
does) and sends the correction on the account's defaults. Critical work keeps its routing and
escalates instead of failing the worker.
