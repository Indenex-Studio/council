# Cloud overflow

Off by default. Settings → Workers → Cloud overflow (`cloud_overflow`, `cloud_overflow_limit`).
New coordinator work already goes to the cloud first when it can ([cloud-first.md](cloud-first.md));
overflow handles work that started out local.

When every worker slot on this computer (`max_workers`) is busy, the queue moves waiting work to a Codex
cloud task instead of letting it wait. The move happens in the ordinary queue pass (spawn, slot
release, heartbeat, startup), under the queue lock, and the moved worker then takes the existing
cloud launch path (`dispatch_cloud_queue`).

## What moves

Only work that has never run and that the cloud can do the same way:

- a writable worker (`edit_in_worktree` / `edit_and_push`) on this computer, not on a device;
- no model chosen for it and no agent-scoped routing policy;
- not graphical, not a review (reviews stay local and read-only), and nothing in its title,
  task or task kind says it needs this computer (the [cloud first](cloud-first.md) rules: GPU,
  art software, local hardware);
- in a project with a GitHub repo, whose branch reservation matches that repo;
- an untouched worktree: no uncommitted changes and no commits beyond its base, and a start
  that is already on GitHub (contained in `origin/<base>`), since the cloud task starts from there.

It keeps its id, number, task, dependencies, branch, base and place in the queue. Its runner
changes to a Codex account (`cloud=1`, `backend='codex'`, no worktree) and its durable queue entry
is rewritten to the new owner in the same transaction (`work_queue::reassign_in`, only for entries
never claimed). The untouched local worktree and its empty local branch are removed. Once moved it
stays in the cloud.

## Capacity

A Codex account takes overflow only while:

- it has fewer than `cloud_overflow_limit` (default 2) Codex cloud tasks of the same project
  starting, running or waiting ([limits](limits.md));
- it isn't at a usage limit and has no exhausted usage window;
- it isn't in a launch cooldown after Codex refused a new task, and is under its running-task
  limit (`cloud_task_limit`, see [cloud-launches.md](cloud-launches.md)); until then the work
  waits here for a local slot instead of being refused and requeued;
- routing policy allows a cloud launch for the work, without an effort override;
- the planner would not hold the moved worker (dependencies, file reservations, provider caps).

The worker's own account is tried first if it is a Codex account, then the least busy one.
