# Project data for the redesign (PR #131)

`src/lib/ui131/data/index.ts` joins what the app already holds about one project into one read-only model. Command,
Workers, Map, Monitor, Timeline and Review each have a selector over it. It has no store, request, timer or clock, and
never changes its input. No component uses it yet.

```ts
import { buildProjectModel, selectCommand } from "../lib/ui131/data";

const model = $derived(buildProjectModel({
  projectId, now: chat.now, connected: !remoteState.offline, project,
  workers: projects.workers, chat: timeline.view, views: projects.view ? [projects.view] : [],
  decisions: projects.openDecisions, dashboard, holds,
}));
const command = $derived(selectCommand(model));
```

Build the model once per project and pass it to the views. Leave out what isn't loaded: absent means unknown.
`dashboard` and `holds` exist only on the desktop, so on Remote dependencies, stages and holds are unknown.
Snapshots of another project are ignored and named in `model.issues`.

| Selector | Gives |
|---|---|
| `selectCommand(model)` | Chat links, both seats, counts, what needs the user, active workers |
| `selectWorkers(model, { archived, role, state })` | Counts and workers, in the order of the thread lists |
| `selectMap(model, { archived })` | Nodes with a depth, dependency and review edges, loops. No pixel layout |
| `traceBlocking(model, id)` | The workers at the end of a blocked chain and what holds each, with the path |
| `selectMonitor(model)` | Running, unconfirmed, waiting and held apart, with ages, slots and data problems |
| `selectTimeline(model, { workerId, kinds, limit })` | Dated entries, newest first. Messages only when asked for. 200 unless `limit` says otherwise |
| `selectReview(model, id)`, `selectReviews(model)` | Review evidence per worker |
| `counts(model)`, `attention(model)` | The shared numbers and the list of what needs the user |

Each `link.view` can be assigned to `app.view`, and `link.itemId` to `app.focusItem`.

## What the words mean

- **Running** needs current evidence: a live process of the same run, or a confirmed Codex stream. This follows
  `workerStatus`, and drops a stream after 45 quiet minutes, as Council does. Everything else that is saved as working is
  `unconfirmed`, with a reason. Claude web sessions always are. A cloud worker of either provider that
  failed or stopped is unconfirmed too, unless Council's records show that no task was made, that Codex reported the end,
  or that the user marked it done. An error, a timeout, Stop and a task ID show none of these.
  A later record with another
  provider, model (the default counts as one) or start ends what the earlier run showed.
  When Remote is offline, nothing is running. Never add the two counts together.
- **`lastConfirmedEvent`** is something the worker's CLI or provider did. It is null when neither the cloud monitor nor a
  loaded conversation shows one, which is normal for a local worker that isn't open. **`lastObservation`** is only when
  Council last looked or wrote. Don't show it as progress.
- **`dependencies: null`** means not known. `[]` means there are none. A `done` dependency is marked done, and no
  known hold or queue phase contradicts it. Admission also checks the saved result and released reservations, which the
  app doesn't get, so don't say that a worker may start.
- **`stage.current: false`** means the dashboard is older than 30 seconds or other records contradict it. A stage that
  follows a review counts only while it fits the latest known verdict and the reviewers' current statuses.
- **`blocking`** says who can move the worker on. Null means that nothing recorded holds it up.
  `waiting_for_slot` appears only for a local worker while a fresh dashboard shows no free slot. Council doesn't publish its
  other reasons (files, usage, provider limits), so a ready worker otherwise has `queue_reason_unknown`.
- **`hold: unknown`** differs from `none`. Only an entry of the holds list gives `ownerCanClear: true`, whatever its phase
  and also when the worker has a session. Acknowledging it stays in Settings, with the exact `record`. With `false` the
  launch stays reserved and there is nothing to acknowledge. `null` means that the list isn't loaded: don't offer it.
  An entry of another run of the worker doesn't count.
- Times more than five seconds after `now` are dropped.

## Review evidence

Nothing here authorizes anything. Council's own gate (`projects/publication.rs`) decides again at each action.

| `binding` | Meaning |
|---|---|
| `published` | The latest verdict passed, and Council's later publication entry names the same commit and the worker's pull request. The loaded conversation shows no message to the worker since the verdict |
| `unconfirmed` | The verdict names one commit. Whether that is still the head isn't known |
| `stale` | Council invalidated the verdict, or it is for another branch |
| `unbound` | It doesn't name one exact commit |
| `none` | The whole conversation is loaded and has no verdict |
| `unknown` | Only the dashboard's verdict is known, or the records contradict each other. `latest.outcome` is `unknown` too when two copies of the latest verdict differ |

Load the worker's conversation (`views`) for full evidence. The dashboard gives only the latest verdict that wasn't
invalidated, and not whether it names one exact commit, so its `revision` is null. Show `recordedCommit` as text.
`standing` is the latest verdict that wasn't invalidated. The dashboard's stage follows it, so a failed or missing review
shows again once a later pass is invalidated.
A review in a cached conversation becomes `stale` once a later dashboard no longer lists it, or another copy shows it so.

Several copies of one conversation are ordered by their own `revision` counter, not by the worker's times. Without a counter
their entries are joined. When a copy shows that later entries exist but aren't loaded, `complete` is false.

A sign-off is `approved` only when its entry, the latest request and the images agree on one commit, as Council's gate
requires. Its commit has 40 or 64 hex digits and isn't all zeros. Pass the answered request (`api.projectChat` without a limit) and `visuals`. Without them it is `unknown`.
Pass `decisions` too, also when it is empty. Without that list a newer request could be missing, so only `pending` is certain.

`openApprovals` has only requests of the run that waits now, from workers, the coordinator and the chat's reviewer, and
only from a copy of the conversation that no later record outdates. `attention` lists each request once: a question stands
for the worker that waits for its answer, a hold for the failed launch behind it, and only the latest sign-off request counts.
A replaced request, or one whose answer is already in the worker's conversation, no longer blocks the worker.

## Not available from the app today

Show these as unknown:

- the current head of a branch or pull request, and whether a pull request is merged
- test and check results per commit, and findings as separate entries (a verdict has one summary text)
- the device of a worker that only the dashboard knows, and dependencies on Remote
- why Council keeps a ready worker in the queue while slots are free, and whether a reservation was given up
- whether an entry of the autopilot log worked out: `action` entries have no status
