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
- The run stops with an error if any finished reply, also in expanded history or after switching, differs from what
  was streamed in its text or its HTML, a draft loses a character, a jump does not reach the newest message, older messages move the row being read, or the page throws.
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

### The other workloads

Measured later in a warm page, with the same two builds on the same kind of container but 2.60 GHz processors, so these
do not compare with the tables above. 4 runs per build. Busy time is median / slowest run. The other figures are
median / 95th percentile / slowest over all events, and long tasks are the total of the 4 runs.

**Tool runs** (60 tool runs). 720 events, 485–496 frames per build and row.

| | Main thread busy, ms | One event, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 597 / 636 → 554 / 585 | 0.6 / 1.3 / 3.0 → 0.6 / 1.2 / 2.3 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Desktop, worker | 526 / 654 → 505 / 572 | 0.7 / 1.2 / 3.4 → 0.7 / 1.1 / 1.6 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, project | 386 / 395 → 385 / 411 | 0.5 / 1.0 / 2.1 → 0.5 / 1.1 / 2.4 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Phone, worker | 345 / 357 → 346 / 356 | 0.6 / 0.8 / 1.8 → 0.6 / 0.9 / 1.5 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |

**Notifications** (60 notifications). 480 events, 245–256 frames per build and row.

| | Main thread busy, ms | One event, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 246 / 263 → 277 / 294 | 0.5 / 1.3 / 2.1 → 0.6 / 1.3 / 3.4 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Desktop, worker | 346 / 423 → 356 / 374 | 0.8 / 1.5 / 2.8 → 0.8 / 1.6 / 4.6 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, project | 183 / 211 → 203 / 215 | 0.5 / 1.1 / 1.7 → 0.5 / 1.0 / 3.7 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Phone, worker | 245 / 257 → 230 / 241 | 0.7 / 1.1 / 1.9 → 0.6 / 1.2 / 2.1 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |

**Loading older history** (five pages). 20 clicks, 237–252 frames per build and row.

| | Main thread busy, ms | Click to shown, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 276 / 320 → 253 / 264 | 195.4 / 227.8 / 244.2 → 193.6 / 221.3 / 221.9 | 16.7 / 16.8 / 66.7 → 16.7 / 16.8 / 50.0 | 8 → 8 |
| Desktop, worker | 451 / 520 → 446 / 542 | 215.6 / 239.7 / 245.5 → 214.7 / 238.3 / 245.0 | 16.7 / 33.4 / 66.7 → 16.7 / 33.4 / 66.7 | 10 → 14 |
| Phone, project | 221 / 236 → 236 / 277 | 183.9 / 215.9 / 222.6 → 185.4 / 226.2 / 228.5 | 16.7 / 16.8 / 50.0 → 16.7 / 16.8 / 50.0 | 7 → 7 |
| Phone, worker | 360 / 381 → 386 / 402 | 203.8 / 214.3 / 215.0 → 204.8 / 214.3 / 230.9 | 16.7 / 33.3 / 50.0 → 16.7 / 33.3 / 50.1 | 0 → 1 |

**Scrolling back in expanded history** (60 wheel notches). 240 wheel events, 366–381 frames per build and row.

| | Main thread busy, ms | Input delay, ms | Input to paint, ms | Frame gap, ms |
|---|---|---|---|---|
| Desktop, project | 237 / 262 → 220 / 223 | 21.6 / 38.1 / 38.9 → 21.9 / 38.2 / 39.5 | 25.2 / 41.8 / 44.3 → 25.3 / 41.8 / 43.8 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 |
| Desktop, worker | 281 / 344 → 278 / 314 | 25.3 / 38.5 / 39.4 → 24.4 / 38.4 / 39.6 | 28.9 / 43.2 / 48.0 → 28.4 / 43.0 / 45.4 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 |
| Phone, project | 166 / 188 → 184 / 217 | 22.0 / 38.6 / 39.2 → 22.0 / 38.4 / 39.5 | 24.3 / 41.1 / 42.9 → 24.5 / 41.1 / 43.1 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 |
| Phone, worker | 202 / 204 → 201 / 204 | 22.2 / 38.7 / 39.8 → 22.2 / 38.6 / 39.9 | 25.3 / 42.0 / 43.5 → 25.2 / 41.8 / 42.8 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 |

**A reply in expanded history** (3,000 characters). 312 events, 290–293 frames per build and row.

| | Main thread busy, ms | One event, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 744 / 820 → 438 / 475 | 3.0 / 6.6 / 12.1 → 1.1 / 2.0 / 12.4 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Desktop, worker | 780 / 988 → 520 / 592 | 3.0 / 6.4 / 10.2 → 1.1 / 2.2 / 10.9 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, project | 584 / 633 → 335 / 351 | 2.7 / 3.9 / 9.9 → 1.0 / 1.5 / 7.7 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, worker | 648 / 660 → 395 / 406 | 2.6 / 3.9 / 6.9 → 0.9 / 1.5 / 7.0 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |

**Returning to the newest message** (ten jumps from the oldest loaded message). 40 jumps, 276–277 frames per build and row.

| | Main thread busy, ms | Jump to shown, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 227 / 239 → 203 / 223 | 20.8 / 22.6 / 23.0 → 20.5 / 22.0 / 22.2 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Desktop, worker | 244 / 282 → 250 / 295 | 21.3 / 22.9 / 24.0 → 21.2 / 24.0 / 25.3 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, project | 139 / 156 → 142 / 157 | 19.5 / 20.7 / 21.6 → 19.5 / 19.9 / 20.5 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Phone, worker | 177 / 180 → 176 / 181 | 20.3 / 20.9 / 21.1 → 20.3 / 21.0 / 21.3 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |

**Switching mid-reply** (leaving and returning three times during 9,000 characters). 912 events, 754–867 frames per build and row.

| | Main thread busy, ms | One event, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 2,856 / 2,963 → 1,142 / 1,264 | 6.7 / 11.8 / 22.1 → 1.2 / 2.5 / 20.9 | 16.7 / 33.4 / 83.4 → 16.7 / 16.8 / 33.4 | 5 → 0 |
| Desktop, worker | 2,742 / 2,909 → 1,159 / 1,337 | 5.9 / 11.4 / 20.2 → 1.2 / 2.3 / 19.3 | 16.7 / 33.3 / 83.3 → 16.7 / 16.8 / 50.0 | 3 → 0 |
| Phone, project | 1,916 / 2,066 → 920 / 933 | 3.0 / 8.9 / 17.4 → 0.9 / 1.7 / 11.7 | 16.7 / 16.8 / 50.0 → 16.7 / 16.7 / 33.2 | 0 → 0 |
| Phone, worker | 1,937 / 1,964 → 937 / 1,014 | 1.7 / 8.5 / 13.8 → 0.9 / 1.6 / 11.0 | 16.7 / 16.8 / 50.1 → 16.7 / 16.8 / 50.0 | 0 → 0 |

Only the parts in which a reply arrives changed. For the rest:

- Loading older history in a worker chat has looked slower on some runs, so it was repeated with a second copy of the
  base (on the first container). The first 10 runs gave 377 and 398 (the two copies) and 425 ms (head). 12 more gave 339,
  334 and 353 ms, with means of 349, 344 and 351. All 22 together leave 209 against 206 ms on average from click to shown.
  If there is a cost, it is a few milliseconds per page of history.
- Desktop notifications looked slower too. 14 runs with a second copy of the base gave 282 and 280 (the two copies) and
  283 ms (head) for the project, and 259, 258 and 260 ms for the worker: noise.
- Retained memory (8.3–9.4 MB of JavaScript heap) and DOM nodes did not change.

Not improved: a reply that is one single block. It still redraws whole, because the block is the unit. 4 desktop runs
gave a median of 1,675 → 1,688 ms for a code block (one event 0.9 → 0.9 ms at the 95th percentile) and 3,873 → 3,870 ms for a
list (6.6 → 6.7 ms). The whole text is also still parsed each time, since later text can change earlier blocks.

### When the reply is finished

A selection, the focused Copy button and a code block's sideways scroll do not always survive the end of a reply:

- **Ask and group chats:** the `finished` event drops the live text at once, and the reply shows "Thinking…" until the
  snapshot with the saved text has been read. Its elements are then new, so all three are lost. This is the usual order.
  They stay only if a snapshot that already has the saved reply is read before the event, for example because something
  else in the chat changed in between. The base keeps them in that case only if the saved text equals the streamed text.
- **Project and worker chats:** the finished reply is a new row in the history, so all three are lost.

While the reply is still arriving, they stay in every chat as long as their own block does not change.
`src/lib/chatNavigation.mounted.test.ts` covers both orders with the real events and a delayed snapshot, and
`scripts/chat-layout.py` does the same in Chromium.
