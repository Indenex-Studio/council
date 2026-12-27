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
- Every note says so.

## How it runs

There is no timer, process or model for it. The heartbeat's full pass (Settings → Workers, every few minutes) calls it for each
project with a coordinator, and with the heartbeat off it is off. It reuses what Council already records:

| Existing record | Used for |
|---|---|
| Timeline entries of reviewers with the reference `disconnect-…` | Lost review streams, with Council's own label for the cause |
| `review` entries of workers | Verdicts per commit |
| `orchestration_tasks` | Which thread reviews which worker |
| `throughput_events` | Workers that entered the queue, and restarts of Council |
| The queue pass's own start checks (`projects/queue_health.rs`) | Since when a queued worker could have started |
| `decisions` | The user's answer that a change was applied |
| `coordinator_notes` | Delivery, across restarts, like every other note |

`track_record` isn't used: it keeps only accepted work, so it can't show what is still going wrong. The dashboard and
Knowledge aren't read either. They repeat the same rows with titles and text that a note must not contain.

## What counts

Over the last 14 days, per project:

| Pattern | Cases | Out of | Not a case |
|---|---|---|---|
| Lost review streams | Codex cloud reviews that lost their stream | Codex cloud reviews that ended or lost it | A loss within 5 minutes of a restart, a result Council couldn't save, a usage limit, sign-in problem or stop (those record no loss) |
| Repeated corrections | Workers that failed review at two or more commits | Workers whose last review passed, that are done, or that had no verdict for 3 days | The same commit reviewed again, a commit that another review passed, a withdrawn or blocked review |
| Stalls in the queue | Workers that waited 30 minutes after passing every start check | Workers that entered the queue | Holds, prerequisites, full slots, account limits, and anything the queue didn't check |

It is a pattern with at least 3 cases out of at least 5, a share of 20%, 12 hours between the first and the last case, and one in
the last 3 days. Lost reviews must concern two different workers. Cases are workers, so pushing or reviewing again adds none.

## Limits

- **Work:** a pass reads at most 32 threads whose timeline changed, each at most once an hour, and the newest 5,000 entries of
  each. Nothing is judged until all changed threads were read. Unchanged projects cause no writes.
- **Storage:** one small row per thread and per stall for 42 days, and 20 advisories per project.
- **Notes:** one a day per project. The same pattern comes back only after 14 days, with 3 new cases and 1.5 times the
  share. A coordinator that was never used, failed or is at its limit gets none.
- **Content:** counts, UTC dates, thread numbers and fixed labels. No titles, messages, findings, logs or errors, and nothing of
  another project.

## After a change

When an approved change is in use, the coordinator asks with `ask_user`:
`Improvement IMP-7 applied at revision <commit or version>?`, with the options `Applied` and `Not applied`. Only the user's `Applied` on
exactly that card starts a comparison. Another revision starts a new one, and `Not applied` ends it. The answer approves nothing.

Council then takes the same count for the 14 days before the card and for the time since. `improvement_advisories`, a read-only
tool for coordinators, shows both:

| Result | When |
|---|---|
| `unknown` | Fewer than 3 days or 10 workers since the change, or fewer than 5 before it |
| `improved`, `regression` | The shares differ by more than chance usually explains (about 90%) |
| `no_clear_change` | Anything else |

A clear result is told once, "no clear change" only after 14 days, and a regression also when an earlier result was better. Council
undoes nothing. A comparison shows that something changed, not that the improvement caused it.

## Example

From the tests, with a made-up history:

> [Council] Improvement advisory IMP-1: cloud reviews keep losing their stream.
> Known: 3 of 9 Codex cloud reviews lost their live stream at least once (33%), 2026-12-09 to 2026-12-23 (UTC): T4 (2026-12-23), T5
> (2026-12-22), T6 (2026-12-21). First loss as Council saw it: launcher exit 2, stream error 1. Impact: 2 of them have no recorded verdict.
> Not known: why the streams were lost. The labels are what Council saw of its local stream, not what happened at the provider. Claude web
> reviews have no stream, so they aren't in these counts. Not counted as lost: 2 next to a restart of Council or with a result it couldn't
> save. Threads whose records couldn't be read in full: 1.
> Next: read these with read_worker and compare the length, account and time of day of these reviews with those that kept their stream. […]

## What is missing

- **Causes.** Council keeps no output of the Codex launcher, on purpose, so an advisory can't say why a stream was lost.
- **Claude web reviews.** They have no stream. One that goes silent is replaced (`web_watch`), and that isn't counted yet.
- **Stalls** are known only from the first start of a version with this check, while Council runs, and when a full pass falls into the
  stall. Reviews that need their own claim are never checked by the queue pass. A restart starts the 30 minutes again.
- **Work on hold** is left out rather than measured: Council doesn't record when a hold began and ended.
- **When a change took effect.** Council counts from when it read the card, so cases between the question and then are in
  neither count.
- **The mix of work** isn't corrected for. Harder tasks after a change look like a regression.
