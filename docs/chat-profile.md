# Profiling long chats

`scripts/chat-profile.mjs` drives production builds of the front end in Chromium and compares them. It uses
made-up data, a stand-in for the Rust side (`scripts/chat-profile/fixture.ts`) and no accounts. The app itself
is not changed and measures nothing.

It needs Playwright and a Chromium, which Claude cloud containers have. They are not dependencies of the
repository. Run it in a cloud container, with nothing else running:

```bash
npm ci
git worktree add ../base <base commit> && ln -s "$PWD/node_modules" ../base/node_modules
(cd ../base && npx vite build --outDir /tmp/base) && npx vite build --outDir /tmp/head
node scripts/chat-profile.mjs --build base=/tmp/base --build head=/tmp/head --trials 4 --only scroll --only stream
node scripts/chat-profile.mjs --build base=/tmp/base --build head=/tmp/head --phase warm --only tools --only notes --only older --only switch
```

`--view desktop --phase cold` and the like split a comparison into shorter runs. Never run two at the same time.

- Builds alternate and swap who goes first, after one discarded run per build. Each run is a fresh page.
- `cold` opens one chat as the first thing the page does, then measures it. A worker is opened from the side pane,
  because going through its project would load and draw the project chat first. The run stops if a chat was already
  read or drawn, or if the two chats share a message, since the app keeps recent Markdown. The browser itself is warm.
- `warm` first visits both chats and streams a short reply. The two are never mixed in one result.
- `scroll` turns a real mouse wheel, 60 notches or more, alone and while a reply arrives. Input delay is from the
  event to its handler, and input to paint is to the frame after it.
- `desktop` is 1440 × 900 through the desktop's IPC code. `phone` is 390 × 844 through Council Remote's code.
- Each chat has 1,200 items of its own. A reply arrives as 40 characters every 16 ms while real key presses go to the message box.
- The run stops with an error if the finished reply differs from the streamed text, a draft loses a character,
  older messages move the row being read, or the page throws.
- `--reply code` and `--reply list` stream one single growing block. `--cpuprofile file` lists the functions that take
  the time (build with `--minify false` for names). `--json file` keeps every sample.
- To tell a small difference from noise, pass a copy of the base as a third build.

The numbers describe Chromium in that container. The desktop window uses WebKitGTK and real IPC, and a real phone is
slower, so they say which build does less work and nothing about the speed anyone will see.

`scripts/bench-chat.mjs` is older and narrower: it times queries and Markdown in Node without a browser.

## Redrawing only the changed blocks of a reply (December 2026)

Base `afa015e`, head `36937df` (later commits change no app code). Chromium 159, Node 22.24, 4 × Xeon 2.10 GHz, no
throttling. Every cell is base → head. Pairs are median / 95th percentile over all events, and totals are medians per run.

A profile of the base showed one costly part. Every few words, the whole reply was sanitized, searched for
thread names and rebuilt, so the cost grew with the reply's length. Tool runs, notifications, paging and plain
scrolling were cheap, and were left alone.

**A 16,000-character reply while typing.** 4 runs per build and row, 244–277 key presses and
1,282–1,561 frames. Long tasks are the total of the 4 runs.

| | Main thread busy, ms | Input delay, ms | Input to paint, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Cold, desktop, project | 5,296 → 1,758 | 3.7 / 28.8 → 0.7 / 2.5 | 17.3 / 40.8 → 13.3 / 19.6 | 16.7 / 33.4 → 16.7 / 16.7 | 23 → 0 |
| Cold, desktop, worker | 5,016 → 1,791 | 3.0 / 27.9 → 0.7 / 2.1 | 16.8 / 44.2 → 12.9 / 19.1 | 16.7 / 33.3 → 16.7 / 16.7 | 10 → 0 |
| Cold, phone, project | 4,957 → 1,517 | 3.6 / 32.7 → 0.7 / 1.9 | 17.1 / 42.6 → 12.3 / 19.6 | 16.7 / 33.2 → 16.7 / 16.7 | 15 → 0 |
| Cold, phone, worker | 4,926 → 1,442 | 3.1 / 27.4 → 0.7 / 1.4 | 17.0 / 37.2 → 12.2 / 19.0 | 16.7 / 16.8 → 16.7 / 16.7 | 12 → 0 |
| Warm, desktop, project | 5,212 → 1,892 | 3.5 / 27.5 → 0.8 / 2.6 | 17.0 / 48.0 → 13.0 / 19.7 | 16.7 / 33.4 → 16.7 / 16.8 | 15 → 0 |
| Warm, desktop, worker | 5,259 → 1,963 | 3.6 / 51.3 → 0.8 / 2.3 | 17.8 / 70.5 → 12.8 / 19.8 | 16.7 / 33.4 → 16.7 / 16.7 | 36 → 0 |
| Warm, phone, project | 5,053 → 1,345 | 3.3 / 29.8 → 0.6 / 1.3 | 17.6 / 50.2 → 12.5 / 19.1 | 16.7 / 16.8 → 16.7 / 16.7 | 17 → 0 |
| Warm, phone, worker | 4,793 → 1,278 | 3.6 / 31.8 → 0.6 / 1.3 | 18.0 / 41.7 → 11.8 / 18.8 | 16.7 / 16.8 → 16.7 / 16.7 | 9 → 0 |

**Scrolling back with the wheel while an 8,000-character reply arrives.** 4 runs, 370–416 wheel events
and 756–804 frames.

| | Main thread busy, ms | Input delay, ms | Input to paint, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Cold, desktop, project | 2,102 → 969 | 25.6 / 51.4 → 22.7 / 39.2 | 27.6 / 53.7 → 24.9 / 41.5 | 16.7 / 16.8 → 16.7 / 16.8 | 0 → 0 |
| Cold, desktop, worker | 2,072 → 946 | 25.5 / 41.9 → 22.7 / 36.8 | 27.4 / 44.5 → 24.8 / 38.9 | 16.7 / 16.8 → 16.7 / 16.7 | 0 → 0 |
| Cold, phone, project | 2,013 → 816 | 25.9 / 47.1 → 22.8 / 39.1 | 27.1 / 48.6 → 24.2 / 40.9 | 16.7 / 16.8 → 16.7 / 16.7 | 0 → 0 |
| Cold, phone, worker | 1,922 → 770 | 25.6 / 44.1 → 22.9 / 39.7 | 26.8 / 45.3 → 24.3 / 41.4 | 16.7 / 16.8 → 16.7 / 16.7 | 0 → 0 |
| Warm, desktop, project | 2,005 → 973 | 25.7 / 44.7 → 22.7 / 38.6 | 27.5 / 45.7 → 25.0 / 40.5 | 16.7 / 16.8 → 16.7 / 16.7 | 0 → 0 |
| Warm, desktop, worker | 2,124 → 1,014 | 25.5 / 57.9 → 22.7 / 37.5 | 27.5 / 60.9 → 25.0 / 38.8 | 16.7 / 33.2 → 16.7 / 16.7 | 0 → 0 |
| Warm, phone, project | 1,800 → 742 | 25.6 / 35.5 → 22.8 / 39.4 | 26.8 / 36.8 → 24.1 / 40.7 | 16.7 / 16.8 → 16.7 / 16.7 | 0 → 0 |
| Warm, phone, worker | 1,719 → 638 | 25.5 / 39.3 → 22.9 / 39.8 | 26.6 / 40.2 → 24.1 / 41.4 | 16.7 / 16.7 → 16.7 / 16.7 | 0 → 0 |

**Scrolling back with nothing arriving.** 4 runs, 240 wheel events and 368–397 frames. No difference, as expected:
the wheel has a delay of its own of up to about 39 ms in this browser, on both builds.

| | Main thread busy, ms | Input delay, ms | Input to paint, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Cold, desktop, project | 179 → 170 | 37.0 / 38.4 → 36.5 / 38.3 | 38.0 / 41.8 → 38.0 / 41.6 | 16.7 / 16.8 → 16.7 / 16.8 | 0 → 0 |
| Cold, desktop, worker | 159 → 171 | 37.0 / 38.8 → 33.6 / 38.4 | 38.0 / 41.1 → 35.6 / 41.3 | 16.7 / 16.7 → 16.7 / 16.8 | 0 → 0 |
| Cold, phone, project | 130 → 140 | 36.7 / 38.6 → 36.4 / 38.8 | 37.8 / 40.6 → 37.6 / 40.6 | 16.7 / 16.8 → 16.7 / 16.8 | 0 → 0 |
| Cold, phone, worker | 130 → 127 | 22.6 / 38.5 → 22.1 / 38.7 | 24.3 / 40.1 → 24.6 / 40.1 | 16.7 / 16.7 → 16.7 / 16.7 | 0 → 0 |
| Warm, desktop, project | 174 → 178 | 34.9 / 38.3 → 34.9 / 38.3 | 35.6 / 41.7 → 35.8 / 41.6 | 16.7 / 16.7 → 16.7 / 16.7 | 0 → 0 |
| Warm, desktop, worker | 165 → 165 | 24.1 / 38.4 → 27.1 / 38.6 | 26.8 / 41.4 → 29.9 / 41.5 | 16.7 / 16.8 → 16.7 / 16.7 | 0 → 0 |
| Warm, phone, project | 120 → 112 | 22.0 / 38.7 → 22.3 / 38.8 | 24.3 / 40.1 → 24.1 / 40.2 | 16.7 / 16.8 → 16.7 / 16.7 | 0 → 0 |
| Warm, phone, worker | 104 → 109 | 22.2 / 38.6 → 22.2 / 38.7 | 24.1 / 39.8 → 24.1 / 40.0 | 16.7 / 16.7 → 16.7 / 16.7 | 0 → 0 |

**Opening a chat**, ms, including the 150 ms the stand-in takes to answer a first read. 4 cold visits (one per fresh
page) and 8 warm ones per build, so the second figure is the slowest.

| | First visit (cold) | Later visit (warm) |
|---|---|---|
| Desktop, project | 273.9 / 296.9 → 267.7 / 303.7 | 33.5 / 50.2 → 49.4 / 53.9 |
| Desktop, worker | 260.0 / 267.2 → 254.9 / 259.3 | 34.2 / 47.7 → 46.1 / 51.2 |
| Phone, project | 285.6 / 303.5 → 287.7 / 295.0 | 35.1 / 52.3 → 34.0 / 54.4 |
| Phone, worker | 247.5 / 267.4 → 249.8 / 260.8 | 30.2 / 33.2 → 29.6 / 33.1 |

The warm desktop medians looked 13–15 ms slower. With 24 visits each and a second copy of the base they were
35.7 (base), 38.0 (its copy) and 36.0 ms (head) for the project, and 35.1, 35.9 and 33.5 ms for the worker: noise.

**Everything else**, main thread busy in ms, 3 warm runs:

| | Tool runs | Notifications | Loading older history | Reply in expanded history | Switching mid-reply |
|---|---|---|---|---|---|
| Desktop, project | 460 → 459 | 191 → 210 | 247 → 241 | 614 → 376 | 2,397 → 1,070 |
| Desktop, worker | 430 → 436 | 300 → 297 | 388 → 453 | 707 → 418 | 2,708 → 1,025 |
| Phone, project | 426 → 390 | 178 → 191 | 240 → 223 | 580 → 342 | 1,933 → 1,032 |
| Phone, worker | 330 → 362 | 238 → 260 | 374 → 399 | 640 → 430 | 1,907 → 983 |

- Loading older history in a worker chat looked slower, so it was repeated with a second copy of the base. The first 10
  runs gave 377 and 398 (the two copies) and 425 ms (head). 12 more gave 339, 334 and 353 ms, with means of 349, 344
  and 351. All 22 together leave 209 against 206 ms on average from click to shown. If there is a cost, it is a few
  milliseconds per page of history.
- Notifications were 7–10% higher in three of the four rows and 1% lower in the other. With 3 runs, that is within
  the spread of either build.
- Retained memory (8.3–9.4 MB of JavaScript heap) and DOM nodes did not change.

Not improved: a reply that is one single block. It still redraws whole, because the block is the unit. 4 runs gave
about 1,530 → 1,560 ms for a code block and 3,300 → 3,510 ms for a list, too few to tell apart from noise.
The whole text is also still parsed each time, since later text can change earlier blocks.

When the reply is finished, the same elements stay on the page in Ask and group chats, so a selection, the focused Copy
button and a code block's sideways scroll survive. `src/lib/markdownStreaming.mounted.svelte.test.ts` and
`scripts/chat-layout.py` check this. Project and worker chats draw the finished reply as a new row in the history, in the
base too, so there these are lost at that moment as before.
