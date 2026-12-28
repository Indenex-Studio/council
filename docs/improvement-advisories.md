# Improvement advisories

Council looks for trouble that keeps coming back in a project's own records and tells that project's coordinator,
once. The coordinator checks the evidence and, if it holds, writes the user a proposal. That is all it does.
The code is `projects/improvement.rs`.

## Who decides

**Each improvement needs the user's own final approval.**

- Council only detects, explains and compares. Because of an advisory it never changes code, settings, routing or prompts,
  never starts or messages a worker, never contacts a provider, never publishes and never loosens a check.
- An advisory, a proposal and a passed independent review are not approval. Neither is silence, the text of a task, or a yes
  to something else or something earlier.
- Approval covers one scope at one revision. When either changes, the user is asked again.
- What follows an approval is ordinary work and goes through the existing cards, reviews and pull requests. There is
  no executor for improvements.
- Every note says so, and gives the words the proposal itself has to end with: that it needs the user's final approval for exactly this
  scope at this revision, that an earlier yes doesn't count, and that a change of either needs a new one. Undoing a change is a change too.

## How it runs

There is no timer, process or model for it. The heartbeat's full pass (Settings → Workers, every few minutes) calls it for each
project with a coordinator, and with the heartbeat off it is off. It reuses what Council already records:

| Existing record | Used for |
|---|---|
| Timeline entries of reviewers with the reference `disconnect-…` | Lost review streams, with Council's own label for the cause |
| `review` entries of workers | Verdicts per commit |
| `orchestration_tasks`, else the `review:…` step in `autopilot_actions` | Which thread reviews which worker, as `autopilot::review_target` finds it |
| Completed `correct` steps in `autopilot_actions` | Findings that Council really sent back |
| `throughput_events` | When workers entered and left the queue, and restarts of Council |
| The queue pass's own start checks (`projects/queue_health.rs`) | When a queued worker could have started, and when it was held |
| `decisions` | The user's answer that a change was applied |

`track_record` isn't used: it keeps only accepted work, so it can't show what is still going wrong. The dashboard and
Knowledge aren't read either. They repeat the same rows with titles and text that a note must not contain.

## How it reaches the coordinator

**An advisory never wakes anyone.** It waits in Council's database and goes with the result of the next Council tool that the
coordinator calls in a turn of its own, once, and is then a note in its chat. It isn't one of the coordinator's waiting notes
(`coordinator_notes`), because those start a stopped coordinator, give an idle one a turn, and are reported when they can't be delivered.
Advice expires after 3 days, also while Council is closed, and is then worked out again from what is true.
When the coordinator fetches it, Council reads what changed and counts again, so the note has the counts and references of that moment.
What no longer holds, for example because a verdict was withdrawn, is taken back instead. The same goes for a result.

## What counts

Over the last 14 days, per project:

| Pattern | Cases | Out of | Not a case |
|---|---|---|---|
| Lost review streams | Codex cloud reviews that lost their stream | Codex cloud reviews that ended or lost it | A loss within 5 minutes of a restart, a result Council couldn't save, a stop, a sign-in problem or a usage limit, also one that Codex named when a follow-up turn was sent |
| Repeated corrections | Workers sent back for correction at two or more commits | Workers whose last review passed, that are done, or that had no verdict for 3 days | The same commit reviewed again, a commit that another review passed and nobody sent back, a withdrawn or blocked review, a failed review nobody acted on |
| Stalls in the queue | Workers that waited 30 minutes after passing every start check | Workers that stalled, or that are known not to have | Holds, prerequisites, full slots, account limits, a time in which nobody checked for over 30 minutes |

- **A correction** is a failed commit whose findings Council sent back (the completed `correct` step), or that another commit for review
  followed. The first is confirmed, and stays a correction when another reviewer passed the same commit. The second is only inferred. It
  covers corrections by the coordinator or the user, which leave no step. The advisory says how many cases are which.
- **A stall** is noted by the queue pass itself, every 30 seconds, so it also counts when the worker started before the next full pass.
  It belongs to the wait it happened in, also when a worker was queued more than once.
- **A restart** may follow a loss. A review isn't judged until 5 minutes after its last loss, and is then read again.
- **A lost stream** needs a stream. When the launcher of a follow-up turn just ended, and nothing shows progress since that turn was sent,
  the review is unknown: neither lost nor fine.
- **Unknown is never "fine", and never a case.** A worker is known not to have stalled only if it left the queue within 30 minutes, or if the checks kept
  finding it held, never 30 minutes apart. All other waits are unknown. Unknown waits and records that can't be read in full are in
  neither column, because what wasn't read could contradict it. The advisory says how many there are.

It is a pattern with at least 3 cases out of at least 5, a share of 20% even if everything unknown was fine, 12 hours between the first and
the last case, and one in the last 3 days. Lost reviews must concern two different workers. Cases are workers, so pushing or reviewing
again adds none.

## Limits

- **Work:** a pass reads at most 32 threads whose timeline changed, each at most once an hour, and the newest 5,000 entries of
  each. Before anything is said, it reads the ones that changed within that hour too, again at most 32. If more are left, it waits.
- **Queue:** each queue event is read once, at most 1,000 per pass, and at most 200 open waits are looked up, the others in later passes.
- **Everything else:** only the newest 500 threads of a project, the newest 500 reviews, workers or waits of a time, and the newest 100
  confirmation cards are looked at. So a whole pass costs the same however much there is. An advisory says when there was more, and a
  comparison is then unknown.
- **Writes:** unchanged projects cause none, apart from one a day for the whole of Council, and one per pass while more than 200 waits are open.
- **Verdicts of lost reviews** are searched for in the newest 5,000 entries of at most 32 reviewed workers. When that isn't enough, the
  advisory says for how many reviews it can't tell, instead of calling them "without a verdict".
- **Storage:** one small row per thread and per wait in the queue for 42 days, and 20 advisories per project.
- **Notes:** one a day per project. The same pattern comes back only after 14 days, with 3 cases that are newer than the last advisory
  or result about it, and 1.5 times the share that was last reported. While a change is being compared, its result says it instead.
- **Content:** counts, UTC dates, thread numbers and fixed labels. No titles, messages, findings, logs or errors, and nothing of
  another project.

## After a change

When an approved change is in use, the coordinator asks with `ask_user`:
`Improvement IMP-7 applied at revision <commit or version>?`, with the options `Applied` and `Not applied`. Only the user's `Applied` on
exactly that card starts a comparison. Another revision starts a new one, the same revision again doesn't, and `Not applied` ends it if
the card names the revision that is being compared. Both answers count only word for word, on a card that offered both. Any other answer
changes nothing. The answer approves nothing.

Council then takes the same count for the 14 days before the card and the 14 days after the answer, once those are over and 3 more
days have passed for them to settle. Work that went on past the end of its 14 days is left out on both sides:
workers with a later verdict, reviews that ended later, and waits that ended, or reached their 30 minutes, later. `improvement_advisories`, a
read-only tool for coordinators, shows both sides, and why a result is unknown:

| Result | When |
|---|---|
| `unknown` | The time isn't over. Or on either side there are fewer than 10 workers, a record that can't be read, an unchecked wait, work that isn't over, or a time that Council didn't follow, didn't keep or that holds more than it looks through. Or another confirmed change, or another revision of this one, came or went in that time |
| `improved`, `regression` | The shares differ by more than chance usually explains (about 90%) |
| `no_clear_change` | Anything else |

A result is told once and then kept as it was. Council undoes nothing. A comparison shows that something changed, not that the
improvement caused it.

## Example

From the tests, with a made-up history:

> [Council] Improvement advisory IMP-1: cloud reviews keep losing their stream.
> Known: 3 of 9 Codex cloud reviews lost their live stream at least once (33%), 2026-12-09 to 2026-12-23 (UTC): T4 (2026-12-23), T5
> (2026-12-22), T6 (2026-12-21). First loss as Council saw it: launcher exit 2, stream error 1. Impact: 2 of them have no recorded verdict.
> Not known: why the streams were lost. The labels are what Council saw of its local stream, not what happened at the provider. Claude web
> reviews have no stream, so they aren't in these counts. Not counted as lost: 2 next to a restart of Council, with a result it couldn't
> save, or where Codex named a sign-in problem or a limit. Left out: 1 whose records couldn't be read in full.
> Next: read these with read_worker and compare the length, account and time of day of these reviews with those that kept their stream. […]

## What is missing

- **Causes.** Council keeps no output of the Codex launcher, on purpose, so an advisory can't say why a stream was lost.
- **Claude web reviews.** They have no stream. One that goes silent is replaced (`web_watch`), and that isn't counted yet.
- **Waits in the queue** are known only from the first start of a version with this check. What the checks found is kept in memory, so a
  restart makes the longer waits around it unknown. So do delivery notices being off. Reviews that need their own claim are never checked by
  the queue pass, so their longer waits are always unknown.
- **`unknown` will be common.** One unreadable record or unchecked wait in the four weeks is enough, and a result takes 17 days, also a
  regression.
- **When a change took effect.** Council only knows when it asked. If the change was in use earlier, the time before contains some of it.
  Cases between the question and the answer are in neither count.
- **The mix of work** isn't corrected for. Harder tasks after a change look like a regression.
- **When a review ended** is taken from its last timeline entry or its last change, whichever is later, when Council first finds it over.
- **Deleted workers** are gone from both counts.
