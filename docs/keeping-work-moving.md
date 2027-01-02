# What keeps work moving

Rules for anything that starts, continues, reviews or publishes a worker. Each one comes from work
that stopped until someone noticed.

1. A failure that can pass (GitHub away, a time limit, a rate limit: `autopilot::may_pass`) is tried
   again. It never decides anything for good.
2. Nothing slow runs while others wait for its lock.
3. Whatever Council gives up on, it tells the coordinator, once.
4. A launch that may have reached Claude or Codex is never repeated by itself, except for a review
   and for a Claude web session that stays silent (below).

## The regular check

`projects/rounds.rs`. Every `heartbeat_minutes` (5), and within a minute after a worker ends, fails or goes
quiet, the coordinator looks over all open work in a fresh, short session. Phases once waited for days
because nothing but running workers was ever looked at, and the long chat had lost track of them.

- **Facts from Council, judgment from the model.** Council builds a page of a few KB from its records: room for
  workers, the plan's phases and steps, cards, workers, the user's latest messages, the project's rules. What to
  start, how many and what can go side by side is up to the session. No rule in the code fills slots.
  An account on which Claude refuses new web sessions (see [cloud-first.md](cloud-first.md)) is no room for cloud work, and the page says so.
- **Every item needs an outcome.** `settle_items` takes one for each item and checks it against the real state: a
  started worker has to exist and move, a wait for a worker or card holds only while somebody
  is on that, a hold needs the user's own words. Any other reason to wait is taken as given, but judged again soon. What is
  missing or untrue comes back.
- **Holds stay.** The page shows the words that put an item on hold, older messages that may be about an open item, `hold_pr`, and who
  stopped a worker. What the user stopped goes on only
  when they say so: a check can't continue, close or replace it, nor start the same card or title again.
- **Skipped without a model** when nothing changed and all work moves. A reason given in words is judged
  again after three hours, or after 30 minutes when there is room for a worker.
- **One coordinator, two sessions.** The chat starts no worker while the check starts one, and the other way round. What it did reaches the chat
  before the chat's next tool call, without waking it, and until then the chat can't start a worker. A check whose account runs out
  after it did something ends there: the next one starts from a new page.
- **It can't fail silently.** After three checks that leave an item open, Council tells the user itself. It also
  does when nobody has been on an item for a day, whatever reasons the coordinator gave, at most once a day for each project. `watch`, which is
  apart from the heartbeat, does so when checks that are due don't get done. Neither needs a model.
- **Cost.** It runs on the coordinator's account, or another with usage left, with Sonnet on Claude. `round_runs` has the
  tokens and the result of every check.

`COUNCIL_REPLAY=<empty folder>` and the test `rounds::tests::replay::replay` rebuild a night on which a phase waited and a
worker's new session was refused (`COUNCIL_REPLAY_CASE=refused`), or on which
the user's hold was long ago and they had stopped a worker (`hold`). It writes the prompt, tools and page there,
answers tool calls from files, and so lets a real model do the check. See `projects/tests/rounds_replay.rs`.

## When work stalls

Every rule here answers something that went wrong before. `projects/stall.rs` looks only at the outcome, every
30 seconds and apart from the heartbeat's other work, so it also notices what nobody foresaw. It says in the
project chat and in a desktop notification that work has stalled, and why, when for 20 minutes:

- news waited for the coordinator, and it neither took any nor did anything. News that waited longer than
  that during a turn is fine as long as the turn shows something; or
- nothing held a queued worker back, and still it didn't start (it then says whether its own queue check, the
  queue's rules or a launch that never came back is in the way). While other workers start it may only be
  next in line, so then this takes an hour; or
- all queued work was held, although neither a worker nor the coordinator was at work that it could wait
  for (it then names what holds it).

The time counts from when Council first sees this, not from the last start.

A queue that waits for running work, a paused project, a coordinator nobody has used and the time a computer
slept are no stall. While a stall lasts it is told again every three hours, and its end once. Queued work
with a known reason is told once for each worker, also to the coordinator. With the heartbeat off nothing is told.

**A coordinator that only looks busy.** Something that arrives after a turn's end can set the chat back to
"working", and then no news reaches it. After five minutes without a word from its CLI it is idle again and
gets its news, but only if no turn, message, tool call or request is open. Nothing is stopped by that:
should the CLI go on after all, the chat is "working" again. A turn that is really open is never cut off,
however long it is silent. The user hears of it instead.

**Editing work on Codex whose connection was lost** can't report its end, and is never repeated by itself.
Two hours after its last sign the coordinator is told once to look at its branch and to give the rest to a new worker.

## Cloud launches

A new cloud worker leaves the queue under `queue_lock` (`claim_cloud_launch`), which makes it count
as starting everywhere. The launch itself, with its download from GitHub, runs afterwards without
that lock and holds only `cloud_start`, so one cloud worker launches at a time and local starts go
on. Another cloud worker waits in the queue and follows as soon as that launch ends.

A launch that fails for a passing reason before the provider was asked for anything goes back to the
queue (`cloud_capacity::try_later`). `cloud_phase` proves it: it becomes `sent` just before the
request. The wait doubles from 1 to 30 minutes, and after 12 tries the worker fails as before.
The thread and its queue entry change together under `queue_lock`.

A merge to the base while Claude's launcher downloads the repository makes that download outdated.
The launch downloads it once more, and after a second merge goes back to the queue like above.

Git commands that use the network end after 10 minutes with their whole process group
(`git::output`). When that happens in Council's own launcher checkout, the locks that Git left are
removed at once. Locks from a crash are removed after 20 minutes, and launches try again until then. A
leftover Claude launcher folder is moved aside.

## Claude web sessions

The Claude CLI can only queue a message for a web session. It can't read the session, say whether it
is alive, or stop it, so a delivered message proves nothing. `projects/web_watch.rs` makes up for it.

- **Check-ins.** Every brief and message asks the session to push an empty commit to
  `council-status-<id>` right after reading it, every 30 minutes and before long steps. The commit has no
  files and doesn't touch the work branch. `Council-Report: <thread id> <n> working: ...` proves that
  message `n` was read. `waiting:` carries a question, which goes to the coordinator. Council reads the
  branch with each read of the work branch and deletes it when the worker is done.
- **Turn reports.** In a repository with Council's hook, Claude Code itself says when a turn ended: an
  empty commit on `council-status-<hash>-turns`, `Council-Turn: <hash> <n> finished`, `background`
  (something still runs) or `failed <why>`, for message `n`. The hash is the thread id's SHA-256, never
  the id: a reviewer signs its verdict with that. Council then asks a session that stopped
  without a finish line after a minute or two, once for each pushed commit, and a reviewer that stopped
  without a verdict the same way. After that, silence counts as below. A report never counts as a finish
  line or a verdict, and one about an older message or an older session says nothing. A usage limit isn't
  asked about. An account, billing or model problem goes to the coordinator at once. See
  [Adding the hook](#adding-the-hook).
- **Silence.** A session owes an answer when it never pushed, or when its push failed review and it
  was sent something since. After 45 minutes without a push or check-in Council asks once. After 45
  more (sooner where check-ins arrive, see below) it starts a fresh session on the same thread and branch, from the last pushed commit and with
  the unanswered messages and findings. Only a finish line answers a message: a checkpoint pushed after
  it doesn't. A session that waits for an answer isn't silent, and what it pushed isn't reviewed yet.
- **Sooner where check-ins arrive.** When a worker of the project checked in during the last week, silence
  says more. A session that never gave a sign is asked after 30 minutes and replaced 35 later: the slowest of 168
  measured sessions took 63 minutes for its first sign. One that did is asked after 45 and replaced 30 later: the longest silence
  of one that finished was 48.
- **Reviewers** check in too, under the hash of their thread, because the id signs their verdict. One that
  shows nothing for 75 minutes is asked for its verdict, and 80 minutes later another review takes its place.
  No measured reviewer gave a verdict later than 74 minutes without being asked. One that shows
  something after it was asked has both waits again. Once reviewers' check-ins are
  known to arrive, the times above hold. One that waits for an answer isn't silent.
- **What the app shows.** `web_watch::web_session` turns these signs into one state for every list and count. *Running* needs a
  push or check-in in the last 45 minutes. Before the first one the worker is *Starting*, and after 45 minutes without one it has
  *Gone quiet*: it may still be working, but Council can't tell. *Waiting* means that it asked something, or hasn't shown a
  sign since its last message. When Council hasn't read its branches since, for example while it was closed, the state is *Unknown*.
  Where the repository's hook reports the end of a turn without a finish line, the worker is *Stopped* and says why, for example a usage limit.
  The worker's page shows the words and time of its last check-in, its last push and a button to open the session.
- **No double work.** The new session starts at a new message number, so a finish line or check-in of
  the old one doesn't count. The old one is told to stop. Nobody force-pushes, so neither can overwrite
  the other. A launch that never reached Claude puts the old session back and is tried again. One that
  may have reached it counts as made.
- **The end.** Council gives up after two fresh sessions at one commit, four launches that never went
  out, or silence of a day, and when the pushed work is gone from the branch (most likely merged). It
  also does when the title or brief of newer work says "continues T12" or "replaces T12" (or names the
  branch that way) and the session didn't answer when asked. Any other mention changes nothing. It then
  frees slot and files and tells the coordinator, who has `restart_worker` and `mark_worker_done`.
- **Account.** The fresh session moves to another Claude account when its own is nearly out, or when
  another session there was replaced in the last six hours. Critical work stays.

The user is never sent to claude.ai to look for a session.

### Adding the hook

This repository has it. For another one, commit `.claude/hooks/turn_report.py` there and add the three
entries of `.claude/settings.json` to its own. Council never does that by itself. Without it, or when a
report can't be pushed, everything works by check-ins and silence alone.

- It needs `python3` and does nothing on the user's computers or in sessions that Council didn't start.
- Claude Code runs a repository's hooks only in cloud sessions that have exactly that one repository.
  Council's sessions do.
- A turn that the user interrupts reports nothing. Neither does one that ends with uncommitted or
  unpushed work the first time, because Claude's cloud then sends the session back to it once.
- The commit holds no files and nothing of the reply, because everyone who can see the repository can read it.

## Files of silent work

A writer reserves the files it declared, or the whole project when it declared none, while Council can
take it for running. Cloud work that went silent (a web session without a finish line, a Codex turn
whose stream was lost, a launch that was never confirmed) gives up its slot and then holds less
(`dispatch::quiet`):

- Only the files its branch changed at the head that was read last, or else the ones it declared.
  Declaring none no longer holds the project.
- Nothing against a writer that declared no files itself, because nothing says that both touch the same one.
- Nothing at all a day after its last sign, message or push.

Each cloud worker writes only its own branch, so letting go too early costs a merge conflict, never
work. A web session whose check-ins Council reads counts as silent only once they were read too, or after that day. A message to the worker makes it count as running again. Whether it finished stays open: its
review, its dependents and an unconfirmed launch's entry for the owner don't change.

Coordinators are asked to give every writer its `files`. `spawn_worker` says so when they are missing,
and a `file_conflict` names the side that declared none.

## Usage limits

A limit ends at its reset, without waiting for a new reading. One without a date holds for an hour.

A local worker cut off by its account's limit (`autopilot::continue_after_limit`, with autonomous
handoffs on) moves to an account with more than 5% left, or continues in the same session once the
limit is over. It waits when the reset is less than 30 minutes away, for critical work, for work on
another computer, and when it has a model that only its own provider offers. A new account means a
new session, which starts with a summary of the work so far.

The account a request named for its worker says where the worker starts. It keeps the worker there
only with `pinned`. Account rules set globally or for the project always hold.

A coordinator whose account is out of usage moves to one with more than 5% left
(`projects/seat_move.rs`), also when it was idle as its account ran out: it moves as soon as there is news for it.

- **Which account.** One of the same provider first, then the other provider, and the second seat's account
  last. Account rules hold. An account that is signed out, or signed in with an API key, is passed over.
- **What it knows.** Its session can't move. The new one starts with a summary of the project chat, the
  recent notes and tool calls and the open questions. It counts as delivered only once that session works, so a
  restart or a failed start doesn't lose it. Text files from the chat aren't in it, nor messages that failed to send.
- **Afterwards** it stays on the new account until that one runs out. The chat says that it moved, and Seats shows where.
- **No account left.** It keeps its session and continues once its limit is over, or moves as soon as another
  account has usage again. Meanwhile the project chat shows that, the time if known, and what the workers are doing.
  In a paused project it says that the coordinator also waits for the resume.
- **Council closes meanwhile.** One that a limit cut off in a turn goes on after the restart, also with the heartbeat off,
  unless the user stopped it. Stopped by hand, only other news brings it back, and only with the heartbeat on.
- An idle coordinator that was never used stays where it is, as does any idle one with the heartbeat off, or in a paused project. The second seat never moves.

## Crashes

A crashed worker that waits for a free slot or for files is still resumed when that takes longer
than ten minutes, and the coordinator is told what it waits for. A worker whose finished process
exits by itself stays idle, so its work is reviewed.

A coordinator that failed for any reason but a lost connection gets its waiting notes at most three times
in a row, also while its process lives on.

## Lost connections

A turn that ends on a lost connection, or because the service is down, is continued until it works. The
thread gets a short note in the same session, not its last message again, and is told that what the turn
already did stands. A request the service refused, or a process that died, doesn't count as a lost
connection. Nothing is sent once someone has written to the thread or stopped it, or when the failure is
a day old, unless Council took the worker on before that. A failed thread with a message on its way is
left alone for five minutes, so no other step sends it a second one.

- **When.** While anything waits for the connection, `projects/net.rs` looks every five seconds whether
  it can connect to Anthropic, OpenAI or GitHub. It sends nothing. Once it can again, everything that
  waits goes on at once, in every project. While it can't, a turn is tried only every ten minutes, in
  case the look is wrong. Otherwise (behind a proxy, or when only the service is down) it is tried right
  away, after 30 seconds, then at growing distances up to ten minutes.
- **Coordinators.** After half an hour, or eight tries, the user is told once.
- **Local workers and reviewers**, while handoffs are on. A drop uses up neither the crash budget nor
  `max_retries`. A cut-off review stays that reviewer's, so no second one starts. A worker waits for its
  slot and files like any other start, and is left alone when newer work replaces it. After eight tries
  within two hours the coordinator is told once.
- **Cloud launches** that wait for GitHub start again at once, and aren't given up during a drop. A try that
  a returning connection starts is extra, so a flapping one doesn't use up the launch's own.

## Watching Codex's connection

Settings → Optimization → **Codex connection** counts the Codex sessions that lost their connection, by
role (coordinator, lead, worker, reviewer) and by the versions of Council and Codex, so a change in either shows
whether it helped. "Answered later" counts the lost ones whose answer reached Council after all. The list
below the table has the latest losses, with their cause, how long the turn had run and how long nothing
had come. It is on this computer only, not on Council Remote.

`projects/codex_health.rs` keeps one row per Codex turn (`codex_turns`), with IDs, times and Council's own
labels, and nothing a CLI printed. Cloud sessions from before that are counted from the loss notices in
their timelines and shown as "Earlier". Losses from before Council wrote such notices aren't known.
"Lost" says nothing about the task, which may have finished at Codex. Sessions on this computer count as
lost when their turn failed on a lost connection.

In trials with codex-cli 0.178.0, 7 of 8 long Codex cloud turns lost their connection 4 to 5 minutes in,
while the task went on. Writing messages meanwhile didn't prevent it, nor did splitting a long command into
short ones. The cause is unknown.

A review in two steps (tests by Claude in the cloud, then Codex on this computer) never waits for
Codex for good: see [cloud-first.md](cloud-first.md#codex-reviews-on-this-computer).

A reviewer is given what the worker was told after its task (`later_instructions` in
`projects/autopilot.rs`), so that it doesn't fail work that a later message asked for.

A Codex cloud worker that ends its turn with a question, without `COUNCIL_READY:`, isn't told to push.
Its lead hears the question, or the coordinator hears of the turn's end.

## Merging

Council clears pull requests and the repository's own workflow merges them. That robot can stop short:
GitHub drops most runs of its timer, and it gives up on checks that failed long ago. `projects/merge_keeper.rs`
looks at each repository's cleared pull requests every five minutes and never merges one itself.

- A pull request whose checks ended over 20 minutes ago gets a pass of the robot, at most one per
  repository in half an hour, whoever started the last one.
- Failed checks that stay for two hours, or a green pull request that stays for three, get the main branch
  merged in by GitHub (`update-branch`, pinned to the commit that was read). That costs a full run of the checks, so only
  two in half an hour, and per pull request one in a day and two in two weeks. A worker that is still at work keeps its branch to itself.
- Stuck again on the new commit, or a clash with main for two hours: the coordinator is told once and that commit
  is left alone until its checks run again. Checks that take over six hours are reported too. The table `merge_keeper` remembers this across restarts.
- A pass merges whatever has the label. So work on hold, a commit that was turned down, and a fix for a player
  report that still waits for the user's yes lose `cleared` first. While GitHub doesn't take it off, that repository gets no
  pass and no update, and the coordinator is told once a day. Somebody who puts it back on a turned-down commit keeps it.
- A robot whose pass hangs for an hour, that failed three times in a row or that can't be started is
  reported too.

Some robots refuse `cleared` on a commit pushed only minutes before, and then want another review. Council
reads that time from `CLEAR_WINDOW` in the robot's workflow (`auto-merge.yml` or `automerge.yml`) or in a script it
runs, on the default branch, each time it clears. A repository without it has no wait. The age of a commit comes from GitHub's log
of pushes (`repos/…/activity`), as commits carry no push time. A commit that is too new is kept in
`autopilot_actions` as `clear-wait`, also across a restart, and `projects/clear_sweep.rs` clears it one minute after the
robot would accept it, for a clock that differs a little. Everything is checked again then: a failed review, a hold, a new commit, a
message to the worker or a newer thread that replaces the work keeps the label off, from the moment the decision was made.
Archiving the finished worker doesn't, nor does a pause when the user published it with their own click. `list_workers` gives the reason when a wait can't end by itself.

`update-branch` makes a new commit, and `cleared` stays on. When the commit that Council cleared is turned
down afterwards, the label comes off the later one too, unless Council cleared that itself. Where a check or proof belongs to one exact commit, it has to run again there.

## Publishing

A passed review stays valid when GitHub is away while the pull request is opened. Every check runs
again on the next try. Any other failure still makes the review stale.

Nobody is asked whether to open a pull request. With automatic handoffs on and "Ask me before the
coordinator changes anything on GitHub" off, `projects/auto_publish.rs` opens it within a pass or two of
the heartbeat, through the same `publish_reviewed` as `open_pr`, and pushes a local worker's later
reviewed commits to it. It needs the same evidence, and a worker that was asked for nothing since.

- **Holds** are recorded, not remembered: `hold_pr`, `hold_pr` in `spawn_worker`, and `not_needed` in
  `mark_worker_done`. A hold stops opening, updating and clearing, and takes `cleared` off. The user's own
  "Push and open PR" ends it. Taking `cleared` off on GitHub is a hold as well: it stays off that commit, for
  `open_pr` too, until `hold_pr` with `hold=false`.
- **Older workers** (created before this was on, or before the setting was last turned back) may have
  been held in words only. The coordinator is told about each once and opens it without asking.
- **One at a time:** `AppState::publishing` keeps Council and the coordinator from publishing the same
  worker at once. A pull request that somebody else opened or closed for the branch is left alone.
- **Other failures** are told to the coordinator once for each commit.

A review that the coordinator started is replaced once when its connection is lost, and also when it
ended without a verdict line, for workers that are already done or visual too. If the replacement ends
without a verdict as well, the coordinator is told.
