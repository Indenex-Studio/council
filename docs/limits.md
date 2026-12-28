# Which limit holds which work

A limit holds only the work that shares what it protects.

| What | Setting or cause | Who shares it |
|---|---|---|
| Parallel workers of a project | `max_parallel`, `provider_caps` (Model routing) | That project, on every computer and in the cloud |
| Places on a computer | `max_workers`, "Workers at once on each computer" | All projects, on that one computer |
| Codex cloud tasks | `cloud_task_limit`, `cloud_overflow_limit` | One project on one Codex account |
| Named `resources` of a task (a GPU, a build slot) | the task's facts | One project, on one computer. All of its cloud tasks count as one place |
| Files | the task's `files` | One project, wherever it runs |
| Codex refused a new task: the cooldown, and the count it refused at | the provider | Every project on that account |
| Usage limits | the provider | Every project on that account |

The values in Settings apply to each project, or each computer, separately. Nothing is divided between them.

`projects/computers.rs` decides where a worker runs. It goes by the address the worker was started
with (`worker_devices`), which is saved before its folder exists there, or else by the device in its
folder's path. Two device names with one address are one computer, and `localhost` is this one.

- Every start checks its own computer: a new worker, the queue and its claim, overflow, Council's own
  turns (corrections, reminders) with the slots reserved for them, crash resumes, instructions and local reviews.
- Council reads the memory of this computer only. It says nothing about work elsewhere, so a worker
  stopped on another computer gets no "memory has recovered" note, and `stop_worker` says so.
- The queue is first come, first served. Work held by a limit of its own is passed over, so it never
  keeps another project's work behind it from starting. For one computer's places the oldest work goes first.
- One cloud worker is launched at a time, in all projects. That is about the download, not a limit.
