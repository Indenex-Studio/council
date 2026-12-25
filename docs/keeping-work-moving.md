# What keeps work moving

Rules for anything that starts, continues, reviews or publishes a worker. Each one comes from work
that stopped until someone noticed.

1. A failure that can pass (GitHub away, a time limit, a rate limit: `autopilot::may_pass`) is tried
   again. It never decides anything for good.
2. Nothing slow runs while others wait for its lock.
3. Whatever Council gives up on, it tells the coordinator, once.
4. A launch that may have reached Claude or Codex is never repeated by itself.

## Cloud launches

A new cloud worker leaves the queue under `queue_lock` (`claim_cloud_launch`), which makes it count
as starting everywhere. The launch itself, with its download from GitHub, runs afterwards without
that lock and holds only `cloud_start`, so one cloud worker launches at a time and local starts go
on. Another cloud worker waits in the queue and follows as soon as that launch ends.

A launch that fails for a passing reason before the provider was asked for anything goes back to the
queue (`cloud_capacity::try_later`). `cloud_phase` proves it: it becomes `sent` just before the
request. The wait doubles from 1 to 30 minutes, and after 12 tries the worker fails as before.
The thread and its queue entry change together under `queue_lock`.

Git commands that use the network end after 10 minutes with their whole process group
(`git::output`). When that happens in Council's own launcher checkout, the locks that Git left are
removed at once. Locks from a crash are removed after 20 minutes, and launches try again until then. A
leftover Claude launcher folder is moved aside.

## Usage limits

A limit ends at its reset, without waiting for a new reading. One without a date holds for an hour.

A local worker cut off by its account's limit (`autopilot::continue_after_limit`, with autonomous
handoffs on) moves to an account with more than 5% left, or continues in the same session once the
limit is over. It waits when the reset is less than 30 minutes away, for critical work, for work on
another computer, and when it has a model that only its own provider offers. A new account means a
new session, which starts with a summary of the work so far.

The account a request named for its worker says where the worker starts. It keeps the worker there
only with `pinned`. Account rules set globally or for the project always hold.

A coordinator at its limit keeps its account, because its session can't move. It gets its waiting
notes and continues when the limit is over.

## Crashes

A crashed worker that waits for a free slot or for files is still resumed when that takes longer
than ten minutes, and the coordinator is told what it waits for. A worker whose finished process
exits by itself stays idle, so its work is reviewed.

## Publishing

A passed review stays valid when GitHub is away while the pull request is opened. Every check runs
again on the next try. Any other failure still makes the review stale.
