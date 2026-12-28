# Interface baseline

What Council's interface does today, recorded so that each slice of the redesign (#131) can be held to it.
`scripts/ui-baseline/` opens the production front end, as `vite build` makes it, in Chromium with generated
data. It drives the page like a person would and compares the result with `baseline.json`, recorded from
production `afa015e47d5ddbfa2a7ae506106873cc41c8487a`.

It changes nothing in the app and adds nothing to it. No real account, project or computer is involved.

## Running it

In a cloud container that has Playwright for Node and Chromium (Claude's have both), after `npm ci`:

```bash
node scripts/ui-baseline/run.mjs                                  # is this tree worse than production? 45 s
node scripts/ui-baseline/run.mjs --only keyboard                  # some of the scenarios
node scripts/ui-baseline/run.mjs --slice command                  # with what that slice may change
node scripts/ui-baseline/run.mjs --shots                          # also save a picture of each size
node scripts/ui-baseline/run.mjs --faults                         # do the checks still catch 12 planted faults? 40 s
node scripts/ui-baseline/run.mjs --measure --against origin/main  # is it slower? 80 s, with nothing else running
```

It exits with 1 when something is worse, slower or missed. Details go to `src-tauri/target/ui-baseline/`.

It isn't a step of `scripts/proof.py`. The proof does run `contract.test.mjs` with the front-end tests. That
needs no browser. It fails when a backend command has no class in `commands.mjs`, or when a scenario is dropped.

## The contract for a slice

1. Branch from `main`. The slice builds and passes without any other slice.
2. If a control moved or was renamed, change `surface.mjs`, the one list of how a person finds things. If
   something in it can't be found any more, the slice lost it.
3. Run the check with `--slice <name>`. Everything that passes on production still passes, and no step reads more
   than it does today. A failure production already has may stay, and is listed.
4. A slice that must read more, or makes a check meaningless, says so with the reason in `SLICES` in
   `contract.mjs`. The reviewer judges the reason. The rules about starting, approving, reaching outside and
   mixing projects can't be excused.
5. New behaviour gets a new scenario or check. It must pass from the start.
6. Run `--measure --against origin/main` and `--faults`.
7. Put the three outputs beside the proof report in the pull request. The reviewer runs them again on the same commit.

Never edit `baseline.json` by hand or in a slice. After a slice lands, `--record` from a clean checkout of `main`
makes the new one; it refuses when the app differs from `main`.

| Slice | Covers | Run while working |
|---|---|---|
| `command` | Three-column project chat | every view, switch projects, keyboard, layout, 300 workers |
| `focus` | The same conversation without the rails | switch projects, reconnect, keyboard, layout |
| `workers` | Workers, queue, activity | 300 workers, switch workers, left alone, hidden window, requests |
| `review` | Findings, checks, decisions tied to a revision | requests and reviews, switch workers, media |
| `look` | Linen, Driftwood, type and spacing | preferences, layout, keyboard |
| `overview` | Operations, Map, Timeline, Monitor | every view, left alone, hidden window, 300 workers |
| `media` | Bookmarks, comparison, annotation | media, every view, switch projects |

Before review, run all scenarios whatever the slice.

## How it proves things

- The page is the shipped bundle under the app's own content policies, with `Object.prototype` frozen as Tauri does.
  Desktop runs through Tauri's IPC entry point, phone through Council Remote's HTTP and event stream.
- Page time stands still and moves only when a scenario says so. Races are arranged by holding an answer back, not
  by waiting. Ten minutes of being left alone take seconds, and a slow computer gives the same result.
- Every command the page sends is kept and has a class: read, probe, launch, approve, external or local. Only the first
  two may come from looking around. An unknown command counts as an action.
- Each generated project's text carries its own marker. A watcher reports two markers in the main area, even for one task.

## What production does today

359 checks: 312 pass, 47 fail. Visiting every view, desktop and phone, starts, approves, writes and plays nothing.

### Failing on production

Recorded, not fixed here. A slice may leave them; the redesign is a chance to clear them.

| Where | What happens |
|---|---|
| Remote, connection gone over 20 s | The page reloads: the open project and an unsent message are lost |
| Middle column with long names, a question or the set-up tip | At 951, 900, 200% zoom and 320 px less than 120 px of conversation is readable, and "New thread" is cut off at most of these. At 900, 200% and 320 the message box can be pushed off the bottom. At 390 only the long project name falls short, with 88 px |
| Reply's Copy button | Tab reaches it but it stays invisible: `.save:focus-visible` in `ProjectTimeline.svelte` styles the wrapper, which never has the focus |
| Search (Ctrl/Cmd+K), then Escape | The cursor doesn't go back to the message box |
| Narrow window, menu closed | Tab still goes through the whole hidden project list |
| Board in a hidden window | Keeps asking GitHub every 2 minutes (5 times in 10 minutes). Orchestration stops, as it should |
| JetBrains Mono, one Cyrillic part | Vite inlines it as `data:`, and the app's `font-src 'self'` blocks it |

Also seen, and not a failure: opening the project with 300 workers on a desktop reads 6 threads, one for each worker
that waits for an answer.

### Reads

Every count is in `baseline.json`. The ones a redesign is most likely to raise:

| Step | Calls |
|---|---|
| Start | 18 on a desktop, 6 of them `parked_list`; 17 on a phone |
| Open a project | `project_chat`, `project_group_chats` |
| Open it again | `project_chat` |
| Open a worker | 2 × `thread_get` |
| Five switches before any answer | 5 × `project_chat`, 2 × `project_group_chats` |
| 100 workers change at once | 1 × `workers_list` |
| Chat, worker, set-up or Ask left alone for 10 min | none |
| Orchestration open for 1 min | 12 × `orchestration_dashboard` |

### Times

Production, 8 runs, 4 cores of Intel(R) Xeon(R) Processor @ 2.10GHz, Chromium 159.0.8154.112. They describe that container only.
Compare builds in one run, never with this table.

| | Median | Lowest–highest |
|---|---|---|
| Start, cold (ms) | 137.9 | 132.5–150.1 |
| Start, cold (KB downloaded) | 1013.3 | 1013.3–1013.3 |
| Start, warm (ms) | 50.9 | 42.8–85.2 |
| Open a project, cold (ms) | 81.6 | 77.9–91.1 |
| Open a project, warm (ms) | 48.6 | 42.5–50.9 |
| Open a project with 300 workers (ms) | 88.4 | 80.9–106.6 |
| Type a letter (ms) | 15.7 | 15.4–15.8 |
| Type a letter, slowest 5% (ms) | 16.9 | 16.8–17.4 |
| Type a letter while a reply streams (ms) | 15.7 | 15.5–15.8 |
| Type a letter while a reply streams, slowest 5% (ms) | 17.2 | 16.7–18.1 |
| Scroll, slowest 5% of frames (ms) | 18.4 | 18.0–18.8 |
| Long tasks in the session (ms) | 116.0 | 56.0–162.0 |
| Elements in the page | 3424.0 | 3424.0–3424.0 |
| Reads after starting | 16.0 | 16.0–16.0 |
| KB read after starting | 59.1 | 59.1–59.1 |

`--measure` builds both commits, warms up, then runs them in turns. Each run is a new browser profile: a cold start, a
start with the caches filled, first and repeated openings, typing with and without a streaming reply, and
scrolling. Something is SLOWER when it lost at least 9 of 10 paired runs, by more than both 10% and 4 ms. Production against itself
gave no difference, and 30 ms added to each key press was reported on all four typing rows and nowhere else.

## Who owns what

| Area | Components | State |
|---|---|---|
| Window, routes, narrow layout (760 px) | `App`, `Sidebar`, `RightPane` | `state.svelte.ts`, `remote.svelte.ts` |
| Project chat | `ProjectChat` → `ProjectTimeline`, `ChatIndex`, `JumpNav`, `Attachments`, `MicButton`, `DecisionCard` | `timeline.svelte.ts`, `projects.svelte.ts`, `historyCache.ts`, `projectDrafts.svelte.ts`, `follow.ts` |
| Worker | `ThreadView` → `WorkerTimeline`, `ToolRun`, `WorkerModel`, `DeliveryStatus`, `IssuePanel` | `timeline.svelte.ts`, `openingThread.ts` |
| Worker list and requests | `WorkersPane`, `PendingApprovals`, `DispatchHolds` | `projects.svelte.ts`, `pendingApprovals.ts`, `threadGroups.ts` |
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
- Screen readers, colour contrast, real touch scrolling, voice, pasted and dropped files, editing settings, creating
  projects and threads, and playing media that does exist.
- `lib/optimization/SettingsPanel` left open, and the phone's home-screen app (service workers are off here).

Other harnesses: `scripts/arrival/check.py` (text settling) passes on production. `scripts/chat-layout.py` stops on production
with "Missing or duplicated reviewer"; it was left as it is, and the cause wasn't looked into. Both need Playwright for Python.
