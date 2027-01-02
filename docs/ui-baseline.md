# Interface baseline

What Council's interface does today, recorded so that each slice of the redesign (#131) can be held to it.
`scripts/ui-baseline/` opens the production front end, as `vite build` makes it, in Chromium with generated
data and drives the page like a person would. It does the same with production `9bf8bd7fac1994ff44176caaca7a6bc0f7fce16d`,
built from the repository and run beside it in the same browser, and compares the two. `baseline.json` is the published record of production.

It changes nothing in the app and adds nothing to it. No real account, project or computer is involved.

## Running it

In a cloud container that has Playwright for Node and Chromium (Claude's have both), after `npm ci`:

```bash
node scripts/ui-baseline/run.mjs                                  # is this tree worse than production? 100 s
node scripts/ui-baseline/run.mjs --only keyboard                  # some of the scenarios
node scripts/ui-baseline/run.mjs --slice command                  # with what that slice may change
node scripts/ui-baseline/run.mjs --shots                          # also save a picture of each size
node scripts/ui-baseline/run.mjs --faults                         # do the checks still catch 46 planted faults? 4 min
node scripts/ui-baseline/run.mjs --measure --against origin/main  # is it slower or heavier? 2 min, with nothing else running
```

`--browser <path>` runs any of these in another Chromium. The clone needs the production commit: `git fetch --unshallow` if it is missing.

It exits with 1 when something is worse, slower or missed. Details go to `src-tauri/target/ui-baseline/`.

It isn't a step of `scripts/proof.py`. The proof does run `contract.test.mjs` with the front-end tests. That
needs no browser. It fails when a backend command has no class in `commands.mjs`, or when a scenario is dropped.

## The contract for a slice

1. Branch from `main`. The slice builds and passes without any other slice.
2. If a control moved or was renamed, change `surface.mjs`, the one list of how a person finds things. If
   something in it can't be found any more, the slice lost it. The same list drives production, so a renamed control needs both
   names (`.or()`). The run says so and fails when it can't get through production.
3. Run the check with `--slice <name>`. Everything that passes on production still passes, and no step reads more
   than it does today. A failure production already has may stay as bad as it is, and is listed. The baseline records
   how bad: which controls and how many, how many pixels, how many reads. More of the same is worse, and so is something new.
4. A slice that must read more, no longer reads something at all, or makes a check meaningless, says so with the reason
   in `SLICES` in `contract.mjs`. The reviewer judges the reason. The rules about starting, approving, sending, reaching outside
   and mixing projects can't be excused.
5. New behaviour gets a new scenario or check. It must pass from the start.
6. Run `--measure --against origin/main` and `--faults`.
7. Put the three outputs beside the proof report in the pull request. The reviewer runs them again on the same commit.

Never edit `baseline.json` by hand or in a slice. After a slice lands, `--record` from a clean checkout of `main`
makes the new one; it refuses when the app differs from `main`.

| Slice | Covers | Run while working |
|---|---|---|
| `command` | Three-column project chat | every view, switch projects, sending, keyboard, layout, 300 workers |
| `focus` | The same conversation without the rails | switch projects, sending, reconnect, keyboard, layout |
| `workers` | Workers, queue, activity | 300 workers, switch workers, left alone, hidden window, requests |
| `review` | Findings, checks, decisions tied to a revision | requests and reviews, switch workers, media |
| `look` | Linen, Driftwood, type and spacing | preferences, layout, keyboard |
| `overview` | Operations, Map, Timeline, Monitor | every view, left alone, hidden window, 300 workers |
| `media` | Bookmarks, comparison, annotation | media, every view, switch projects |
| `features` | The feature list in the rail, only running work on the right | every view, switch projects, reconnect, 300 workers, cold and warm |

Before review, run all scenarios whatever the slice.

## How it proves things

- The page is the shipped bundle under the app's own content policies, with `Object.prototype` frozen as Tauri does.
  Desktop runs through Tauri's IPC entry point, phone through Council Remote's HTTP and event stream.
- Page time stands still and moves only when a scenario says so. Races are arranged by holding an answer back, not
  by waiting. Ten minutes of being left alone take seconds, and a slow computer gives the same result.
- Every command the page sends is kept and has a class: read, probe, launch, approve, external or local. Only the first
  two may come from looking around. An unknown command counts as an action.
- That holds for the whole visit: after its last step each scenario lets five more seconds pass and looks at everything
  since the start. What a scenario does on purpose, such as Approve or a message, covers one call. The scenario names its destination,
  text, pictures and seats beforehand; nothing is taken over from what the page sent. Only a message's random id is left open.
- `clipboard_image` counts as an action although it sounds like a read: Rust saves the picture it finds. The page's own use of the
  clipboard, reading or writing, counts as reaching outside. The harness answers it, so the computer's clipboard is never touched.
- Fewer reads count only while the view still shows its content and every worker's row shows its real state, also
  after 100 changes at once, changes during a read and a lost connection.
- Whatever goes outside, mixes projects, breaks or asks for an action is reported to the harness at once and also written down, so
  a reload loses nothing, not even what a page does while it is being replaced.
- Browsers draw text a little differently and fetch files of their own: the full Chromium loads the tab's icon at each start, the
  headless one doesn't. So amounts and files are compared only with production in the same browser. The record still
  decides what production passes: there a browser may shift an amount, but never a yes or a no. The record also says what
  is measured: a scenario, check, step or read that it has is still missing when both of today's runs leave it out. Chromium 153 and 159 both give 0 worse.
- A planted fault counts as caught only for a failure that is new beside the same build without it, in the same browser. That
  clean build runs twice first and has to agree with itself.
- Each generated project's text carries its own marker. A watcher reports two markers in the main area, even for one task.

## What production does today

617 checks: 604 pass, 13 fail. Visiting every view, desktop and phone, starts, approves, writes and plays nothing.

### Failing on production

Recorded, not fixed here. A slice may leave them; the redesign is a chance to clear them.

| Where | What happens |
|---|---|
| Remote, connection gone over 20 s | The page reloads: the open project and an unsent message are lost |
| Middle column with a long worker title | Less than 120 px of conversation is readable: 119 px at 951, and only 8 px at 200% zoom and at 320 |
| Board in a hidden window | Keeps asking GitHub every 2 minutes (5 times in 10 minutes). Orchestration stops, as it should |
| JetBrains Mono, one Cyrillic part | Vite inlines it as `data:`, and the app's `font-src 'self'` blocks it |

The redesign cleared the other 36 failures of the first record, made from `afa015e`. At 200% zoom and 320 px
the readable part of the conversation is shorter than it was then.

Also seen, and not a failure: opening the project with 300 workers on a desktop reads 6 threads, one for each worker
that waits for an answer.

### Reads

Every count is in `baseline.json`. The ones a redesign is most likely to raise:

| Step | Calls |
|---|---|
| Start | 18 on a desktop, 6 of them `parked_list`; 17 on a phone |
| Open a project, cold | `project_chat`, `project_group_chats`, `design_get` |
| Open it again, warm | `project_chat` |
| Open a worker, cold or warm | 2 × `thread_get` |
| Five switches before any answer | 5 × `project_chat`, 2 × `project_group_chats` |
| 100 workers change at once | 1 × `workers_list` |
| Chat, worker, set-up or Ask left alone for 10 min | none |
| Cold start, files | 5 on a desktop, 4 on a phone, which fetches one more font with the first project |
| Warm start, files | 1, the page itself. The reads are the same as cold |
| Orchestration open for 1 min | 12 × `orchestration_dashboard` |

### Times, files and sizes

Production, 8 runs, 4 cores of Intel(R) Xeon(R) Processor @ 2.30GHz, Chromium 159.0.8154.112. They describe that container only.
Compare builds in one run, never with this table.

| | Median | Lowest–highest |
|---|---|---|
| Phone: cold start (ms) | 183.3 | 165.7–193.1 |
| Phone: cold start, files fetched | 4 | always |
| Phone: cold start, KB of files | 1683.8 | always |
| Phone: cold start, reads | 17 | always |
| Phone: cold start, KB read | 229.9 | always |
| Phone: warm start (ms) | 59.3 | 49.4–67.9 |
| Phone: warm start, files fetched | 1 | always |
| Phone: warm start, KB of files | 0.7 | always |
| Phone: warm start, reads | 17 | always |
| Phone: warm start, KB read | 229.9 | always |
| Phone: open a project, cold (ms) | 66.1 | 60.8–74.6 |
| Phone: open two projects, cold, reads | 6 | always |
| Phone: open two projects, cold, KB read | 24.6 | always |
| Phone: open a project, warm (ms) | 29.3 | 25.4–35.0 |
| Phone: open two projects, warm, reads | 2 | always |
| Phone: open two projects, warm, KB read | 2.4 | always |
| Desktop: cold start (ms) | 170.2 | 156.6–191.2 |
| Desktop: cold start, files fetched | 5 | always |
| Desktop: cold start, KB of files | 1700.0 | always |
| Desktop: cold start, reads | 18 | always |
| Desktop: cold start, KB read | 229.9 | always |
| Desktop: warm start (ms) | 56.6 | 47.2–62.8 |
| Desktop: warm start, files fetched | 1 | always |
| Desktop: warm start, KB of files | 0.7 | always |
| Desktop: warm start, reads | 18 | always |
| Desktop: warm start, KB read | 229.9 | always |
| Desktop: open a project, cold (ms) | 68.9 | 65.3–80.7 |
| Desktop: open two projects, cold, reads | 6 | always |
| Desktop: open two projects, cold, KB read | 24.6 | always |
| Desktop: open a project, warm (ms) | 36.3 | 30.9–41.2 |
| Desktop: open two projects, warm, reads | 2 | always |
| Desktop: open two projects, warm, KB read | 2.4 | always |
| Open a project with 300 workers (ms) | 72.8 | 63.8–86.8 |
| Type a letter (ms) | 15.7 | 15.5–15.8 |
| Type a letter, slowest 5% (ms) | 16.7 | 16.3–18.5 |
| Type a letter while a reply streams (ms) | 15.8 | 15.5–16.0 |
| Type a letter while a reply streams, slowest 5% (ms) | 18.0 | 16.7–19.3 |
| Scroll, slowest 5% of frames (ms) | 18.2 | 18.1–18.9 |
| Long tasks in the session (ms) | 0.0 | 0.0–109.0 |
| Elements in the page | 867 | always |

`--measure` builds both commits, warms up, then runs them in turns. Each run is a new browser profile on a phone and on a
desktop: a cold start, two warm ones, projects opened for the first and the second time, then on the desktop typing with and
without a streaming reply, and scrolling. A time is SLOWER when it lost at least 9 of 10 paired runs, by more than both 10% and 4 ms.
A count or size is MORE when it rose by over 10%; smaller rises in reads are for the baseline check, which compares each command.
Sizes are uncompressed bytes of UTF-8, 1024 to a KB. Production against itself gave no difference, and 30 ms added to each key press was reported on all four
typing rows and nowhere else.

## Who owns what

| Area | Components | State |
|---|---|---|
| Window, routes, narrow layout (760 px) | `App`, `Sidebar`, `RightPane` | `state.svelte.ts`, `remote.svelte.ts` |
| Project chat | `ProjectChat` → `ProjectTimeline`, `ChatIndex`, `JumpNav`, `Attachments`, `MicButton`, `DecisionCard` | `timeline.svelte.ts`, `projects.svelte.ts`, `historyCache.ts`, `projectDrafts.svelte.ts`, `follow.ts` |
| Worker | `ThreadView` → `WorkerTimeline`, `ToolRun`, `WorkerModel`, `DeliveryStatus`, `IssuePanel` | `timeline.svelte.ts`, `openingThread.ts` |
| Worker list and requests | `WorkersPane`, `PendingApprovals`, `DispatchHolds` | `projects.svelte.ts`, `pendingApprovals.ts`, `features.svelte.ts` (the feature list in the rail) |
| Ask and group chats | `Ask`, `GroupChat`, `ProjectGroup`, `Reply` | `chat.svelte.ts` |
| Search | `QuickSwitcher`, `IndexView` | |
| Orchestration | `OrchestrationView`, `Routing*`, `ModelPolicy`, `lib/optimization/` | `orchestration.ts`, `dashboardLayout.ts` |
| Shared files and media | `Visuals`, `VisualThumb`, `ModelViewer`, `Artifacts`, `ArtifactPreview`, `Files` | `images.svelte.ts`, `artifacts.svelte.ts` |
| Look | `app.css` | `themes.ts`, `fonts.ts` |
| Talking to Rust | | `api.svelte.ts` |

Refreshing on a timer: `OrchestrationView` (5 s, stops when hidden), `BoardView` (2 min, doesn't), and `lib/optimization/SettingsPanel`.

## What this doesn't cover

- **The real window.** Council uses WebKitGTK; this is Chromium. Text widths, scrolling and speed differ. The proof opens the
  real window but doesn't measure it.
- **Rust.** `backend.mjs` answers from memory with the paging and revision rules of `chat_view` and `thread_view`.
  SQLite, permission enforcement and the models are covered by the Rust tests.
- **Times below one frame.** A key press always waits for the next frame, so typing shows about 16 ms at best.
- Screen readers, colour contrast, real touch scrolling, voice, copying on purpose, dropped files, real pastes (the test hands the message box a file itself), editing settings, creating
  projects and threads, and playing media that does exist.
- `lib/optimization/SettingsPanel` left open, and the phone's home-screen app (service workers are off here).

Other harnesses: `scripts/arrival/check.py` (text settling) and
`scripts/chat-layout.py` (chat positions while text arrives), and `scripts/search-jump/check.py` (search jumps). All need Playwright for Python.
