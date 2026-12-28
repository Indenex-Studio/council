# Resilient Codex cloud launches

Cloud work stays in the cloud. Local is a last resort for work that has no cloud path at all
(no GitHub repository, GPU or desktop-only software); nothing below moves work to this computer.

## Running-task cap and cooldown (`projects/cloud_capacity.rs`)

- A new Codex cloud task starts only while its project runs fewer than `cloud_task_limit`
  (Settings → Workers, default 12) Codex cloud tasks on its account. Other projects don't count. Idle tasks have finished their turn and
  don't count, nor do tasks whose stream was lost at least 45 silent minutes ago. The rest wait in the
  queue.
- Codex reports its own concurrent-task limit only on stderr, with nothing on stdout. A launch
  counts as refused only when its CLI exited with an empty stdout *and* its stderr names a
  capacity or rate limit ("too many", "concurrent", "rate limit", "429", "try again later"…).
  Any other empty exit (a crash, a sign-in, environment, model or usage error) stays an uncertain
  "No cloud task ID received" failure that may exist in Codex, and is never retried by itself. A
  refusal puts the account in a cooldown (1, 2, 4 … 30 min, doubling per refusal in a row) and remembers
  the number of tasks that were running for 30 minutes, so the queue stops just under it. An
  accepted launch ends the cooldown. The remembered limit lapses 30 minutes after the last
  refusal. Both are Codex's own and hold every project on that account.
- Nothing the CLI printed is kept: a prompt, a path or a credential can stand anywhere in it. The
  worker's error, the log and the notice about a lost stream use Council's own fixed words. They name a
  limit, a sign-in problem or a lost stream only when a line begins exactly as the CLI words one and the
  prompt doesn't contain it (`projects/worker/disconnect.rs`). Otherwise they say that the reason wasn't
  recognized. Refusals don't notify the coordinator, since nothing needs doing.
- Launches refused in one burst count as one strike, so a burst doesn't jump to the longest wait.

## Refused launches go back to the cloud queue (`projects/cloud_rescue.rs`)

The refused worker fails with "Codex did not accept the cloud task: <reason>". The queue's next
pass puts it back as a fresh, unsent cloud launch of the same worker (same thread, branch, task
and dependencies, so dependents keep waiting on it): the thread returns to an unsent launch and
its durable queue entry goes back to `queued` (WorkerDied, then RetryCleared). The ordinary
admission pass launches it again once its account has room. Only workers that nothing ever
arrived from Codex for (no reply, tool call or confirmed run) qualify. After 12 refusals of the
same worker it stays failed for the user to retry, and the coordinator is told. Workers that older builds failed with "No
cloud task ID received" may exist in Codex and are left for the user.

## Work that can't push

Codex cloud environments often can't push to GitHub. Every cloud brief, push request and cloud
correction tells the task to end its reply with its commits as `git format-patch` output between
`COUNCIL-PATCH-BEGIN` and `COUNCIL-PATCH-END` when it can't push. With autonomous handoffs on,
Council applies that patch here (`git am --3way` in a throwaway worktree, all hooks off) on the
base on GitHub, or on the reviewed head for a correction, and pushes the branch without forcing,
only when the local repository's configured `origin` is the project's GitHub repository. Each
patch is applied once; a fetch or push that fails (network, sign-in) is retried on a later pass.
Pushing the patch is a GitHub write Council makes by itself, so it happens only while "Ask before
changing GitHub" (`github_confirm_writes`) is off. With it on, the patch waits, Council says so
once (thread, coordinator, desktop notice), and pushes it on a later pass after the setting is
turned off.
Only replies after the request count for a correction. A finished turn with no branch and no patch gets one push request, then an
escalation.

## Corrections and routing

A correction resumes the worker on its route. When policy routing now blocks that route and the
work isn't critical, Council records `routing_fallback` on the task (routing then ignores
`task_kind`, `risk`, `complexity` and `context_tokens`, as a reviewer launch without task facts
does) and sends the correction on the account's defaults. The flag stays for the worker's later
turns. New workers and reviews fall back the same way (see the orchestration contract). Critical work keeps its routing and
escalates instead of failing the worker.
