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
node scripts/chat-profile.mjs --build base=/tmp/base --build head=/tmp/head --trials 4 --phase warm --only tools --only notes --only older --only switch --only offscreen
node scripts/chat-profile.mjs --build base=/tmp/base --build head=/tmp/head --trials 4 --phase warm --chat project --reply workers --only stream --only switch
node scripts/chat-profile.mjs --build base=/tmp/base --build head=/tmp/head --trials 4 --phase warm --chat project --view desktop --reply code --only stream # and --reply list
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
  was streamed in its text or its HTML, a draft loses a character, a jump does not reach the newest message, older
  messages move the row being read, or the page throws.
- Replies are looked up by their own seat. `switch` holds back the last 400 characters until the intended chat shows the
  reply again, so every switch happens during the reply. `offscreen` is a case of its own: the end of the reply and the
  finished message arrive while the other chat is open. The run stops if they show up there, or if the reply is not
  shown once and whole after returning. Both also hold on a slower page (`--throttle 6`).
- `--reply code` and `--reply list` stream one single growing block. `--reply workers` names one of 500 workers in each paragraph.
- `--cpuprofile file` lists the functions that take the time (build with `--minify false` for names). `--json file` keeps every sample.
- To tell a small difference from noise, pass a copy of the base as a third build.

The numbers describe Chromium in that container. The desktop window uses WebKitGTK and real IPC, and a real phone is
slower, so they say which build does less work and nothing about the speed anyone will see.

`scripts/bench-chat.mjs` is older and narrower: it times queries and Markdown in Node without a browser.

## On the redesigned interface

Base `f868e63` (v0.2.0), head: the change below carried over to it. Warm project chat on the desktop, 2 runs per build, medians.

| | Base | Head |
|---|---:|---:|
| Main thread while a reply streams, ms | 4816 | 2022 |
| Script while a reply streams, ms | 2314 | 505 |
| Input delay, 95th percentile, ms | 19.4 | 2.6 |
| Input to paint, 95th percentile, ms | 38.5 | 20.2 |
| Main thread while switching during a reply, ms | 2216 | 1227 |

## Redrawing only the changed blocks of a reply (December 2026)

Measured before the redesign.


Base `afa015e`, head `b9dbd0d` (since then only which inline code counts as naming a worker has changed). Chromium 159, Node 22.24, 4 × Xeon 2.60 GHz, no
throttling. All figures come from one container and from 4 runs per build. Every cell is base → head. Busy time is the
median / slowest run, long tasks are the total of the 4 runs, and the rest is median / 95th percentile / slowest over
all events.

A profile of the base showed one costly part. Every few words, the whole reply was sanitized, searched for
thread names and rebuilt, so the cost grew with the reply's length. Tool runs, notifications, paging and plain
scrolling were cheap, and were left alone.

**A 16,000-character reply while typing.** 235–277 key presses and 1,112–1,558 frames per build and row.

| | Main thread busy, ms | Input delay, ms | Input to paint, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Cold, desktop, project | 5,501 / 5,765 → 2,032 / 2,413 | 4.9 / 46.9 / 125.5 → 0.9 / 2.2 / 39.6 | 19.0 / 64.4 / 131.7 → 13.8 / 19.8 / 50.8 | 16.7 / 50.0 / 133.4 → 16.7 / 16.7 / 50.0 | 58 → 1 |
| Cold, desktop, worker | 5,803 / 6,048 → 2,074 / 2,159 | 4.7 / 56.1 / 126.4 → 0.9 / 2.3 / 46.1 | 21.1 / 69.1 / 142.7 → 13.7 / 19.9 / 53.3 | 16.7 / 66.7 / 216.7 → 16.7 / 16.7 / 50.1 | 71 → 0 |
| Cold, phone, project | 5,182 / 5,204 → 1,564 / 1,594 | 3.8 / 47.8 / 109.9 → 0.7 / 1.5 / 12.5 | 17.7 / 55.2 / 115.0 → 12.4 / 19.0 / 21.6 | 16.7 / 33.3 / 116.8 → 16.7 / 16.7 / 50.1 | 39 → 0 |
| Cold, phone, worker | 5,105 / 5,172 → 1,524 / 1,562 | 3.2 / 36.4 / 104.1 → 0.7 / 1.6 / 2.1 | 18.0 / 54.9 / 130.5 → 12.1 / 19.1 / 21.8 | 16.7 / 33.3 / 116.7 → 16.7 / 16.7 / 50.1 | 41 → 0 |
| Warm, desktop, project | 5,347 / 5,490 → 1,886 / 1,944 | 3.8 / 36.1 / 109.4 → 0.8 / 1.9 / 43.8 | 19.0 / 53.6 / 115.2 → 13.3 / 19.1 / 52.5 | 16.7 / 49.9 / 133.3 → 16.7 / 16.7 / 49.9 | 44 → 0 |
| Warm, desktop, worker | 5,343 / 5,363 → 1,841 / 1,915 | 3.7 / 38.0 / 80.8 → 0.8 / 2.2 / 39.7 | 18.0 / 65.2 / 126.6 → 13.4 / 19.7 / 47.1 | 16.7 / 50.0 / 133.3 → 16.7 / 16.8 / 33.4 | 50 → 0 |
| Warm, phone, project | 5,178 / 5,252 → 1,603 / 1,606 | 3.2 / 49.0 / 83.7 → 0.7 / 1.6 / 4.7 | 17.5 / 56.7 / 91.3 → 12.3 / 18.9 / 19.9 | 16.7 / 33.4 / 116.7 → 16.7 / 16.8 / 33.4 | 43 → 0 |
| Warm, phone, worker | 5,197 / 5,339 → 1,619 / 1,817 | 4.0 / 42.5 / 98.4 → 0.8 / 1.9 / 31.0 | 18.4 / 56.2 / 108.3 → 12.5 / 19.6 / 37.5 | 16.7 / 33.4 / 133.3 → 16.7 / 16.8 / 33.5 | 52 → 0 |

**Scrolling back with the wheel while an 8,000-character reply arrives.** 366–414 wheel events and
752–804 frames.

| | Main thread busy, ms | Input delay, ms | Input to paint, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Cold, desktop, project | 2,328 / 2,398 → 1,072 / 1,348 | 26.3 / 52.3 / 102.8 → 23.0 / 33.4 / 54.9 | 28.4 / 54.3 / 105.3 → 25.3 / 35.5 / 55.9 | 16.7 / 16.8 / 50.1 → 16.7 / 16.8 / 33.4 | 0 → 0 |
| Cold, desktop, worker | 2,452 / 2,460 → 1,121 / 1,146 | 26.3 / 62.0 / 93.6 → 22.9 / 35.3 / 54.7 | 28.6 / 64.4 / 95.9 → 25.2 / 37.6 / 55.7 | 16.7 / 33.3 / 66.7 → 16.7 / 16.8 / 33.4 | 1 → 0 |
| Cold, phone, project | 2,081 / 2,133 → 805 / 820 | 26.2 / 41.5 / 76.8 → 23.2 / 39.8 / 41.1 | 27.5 / 42.9 / 78.2 → 24.5 / 41.4 / 42.7 | 16.7 / 16.8 / 33.4 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Cold, phone, worker | 2,074 / 2,121 → 786 / 820 | 26.1 / 40.3 / 77.9 → 23.1 / 39.8 / 49.6 | 27.4 / 41.9 / 79.4 → 24.5 / 41.6 / 50.8 | 16.7 / 16.8 / 33.4 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Warm, desktop, project | 2,190 / 2,245 → 997 / 1,067 | 26.1 / 51.0 / 105.4 → 22.9 / 30.1 / 55.2 | 28.0 / 53.7 / 109.5 → 25.2 / 31.9 / 56.2 | 16.7 / 16.8 / 66.6 → 16.7 / 16.8 / 33.4 | 0 → 0 |
| Warm, desktop, worker | 2,206 / 2,282 → 976 / 996 | 26.3 / 46.8 / 89.2 → 22.8 / 38.7 / 55.1 | 28.3 / 49.0 / 91.6 → 25.1 / 40.5 / 56.1 | 16.7 / 16.8 / 50.0 → 16.7 / 16.8 / 33.4 | 0 → 0 |
| Warm, phone, project | 2,010 / 2,094 → 854 / 872 | 26.2 / 43.5 / 76.7 → 23.1 / 39.7 / 48.2 | 27.5 / 45.1 / 78.2 → 24.5 / 41.5 / 49.6 | 16.7 / 16.8 / 33.4 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Warm, phone, worker | 2,075 / 2,125 → 808 / 884 | 26.2 / 47.6 / 247.2 → 23.2 / 39.9 / 51.4 | 27.5 / 48.8 / 250.6 → 24.6 / 41.8 / 54.0 | 16.7 / 16.8 / 150.0 → 16.7 / 16.7 / 16.8 | 2 → 0 |

**Scrolling back with nothing arriving.** 240 wheel events and 368–397 frames. No difference, as expected:
the wheel has a delay of its own of up to about 40 ms in this browser, on both builds.

| | Main thread busy, ms | Input delay, ms | Input to paint, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Cold, desktop, project | 181 / 200 → 175 / 208 | 36.7 / 38.5 / 39.2 → 36.7 / 38.5 / 39.5 | 37.9 / 41.5 / 42.3 → 37.7 / 41.4 / 43.4 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Cold, desktop, worker | 185 / 211 → 171 / 186 | 35.7 / 38.3 / 38.8 → 36.5 / 38.4 / 40.1 | 37.3 / 41.0 / 42.5 → 38.1 / 41.2 / 42.8 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Cold, phone, project | 121 / 130 → 119 / 125 | 37.0 / 38.6 / 39.6 → 36.8 / 38.6 / 40.3 | 38.0 / 40.4 / 42.0 → 37.9 / 40.4 / 42.3 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Cold, phone, worker | 114 / 116 → 115 / 118 | 22.4 / 38.7 / 39.7 → 21.9 / 38.6 / 39.4 | 23.7 / 39.9 / 41.6 → 23.8 / 40.0 / 40.7 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Warm, desktop, project | 162 / 174 → 162 / 183 | 34.7 / 38.4 / 39.0 → 34.4 / 38.4 / 39.5 | 35.7 / 41.2 / 42.4 → 35.2 / 41.0 / 44.1 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Warm, desktop, worker | 153 / 172 → 153 / 163 | 34.9 / 38.4 / 40.0 → 35.1 / 38.5 / 39.4 | 35.7 / 40.9 / 43.4 → 35.7 / 41.0 / 43.2 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Warm, phone, project | 119 / 123 → 120 / 123 | 22.2 / 38.5 / 39.5 → 22.5 / 38.6 / 39.7 | 24.2 / 40.1 / 40.7 → 24.1 / 39.9 / 41.3 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Warm, phone, worker | 119 / 132 → 121 / 127 | 22.0 / 38.3 / 38.7 → 22.2 / 38.6 / 39.5 | 24.0 / 39.6 / 41.0 → 23.9 / 39.9 / 41.2 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |

**Opening a chat**, ms, including the 150 ms the stand-in takes to answer a first read. 4 cold visits (one per fresh
page) and 8 warm ones per build.

| | First visit (cold) | Later visit (warm) |
|---|---|---|
| Desktop, project | 275.9 / 291.1 / 291.1 → 278.2 / 296.1 / 296.1 | 35.6 / 67.7 / 67.7 → 36.8 / 39.5 / 39.5 |
| Desktop, worker | 271.3 / 279.3 / 279.3 → 253.8 / 280.5 / 280.5 | 31.4 / 32.2 / 32.2 → 32.0 / 33.2 / 33.2 |
| Phone, project | 278.7 / 280.8 / 280.8 → 275.7 / 279.8 / 279.8 | 34.0 / 36.0 / 36.0 → 35.5 / 37.9 / 37.9 |
| Phone, worker | 242.2 / 249.5 / 249.5 → 241.8 / 243.1 / 243.1 | 30.4 / 33.4 / 33.4 → 31.2 / 32.2 / 32.2 |

### A reply that names many workers

`--reply workers`: 500 paragraphs, each naming another worker. An earlier version of this change (`183c2b1`) looked every
worker up again for every paragraph and was much slower than the base here. Now the list of workers is read once per
reply, and when a worker appears only the paragraphs naming it are linked again. Cells are base → `183c2b1` → head, 4 runs
each, in a project chat.

**While typing.** 183–224 key presses.

| | Main thread busy, ms | One event, ms | Input delay, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Desktop | 4,304 / 4,362 → 10,663 / 10,802 → 1,820 / 2,055 | 8.4 / 14.8 / 28.5 → 23.6 / 77.3 / 106.7 → 1.6 / 2.4 / 22.1 | 3.0 / 45.1 / 98.5 → 84.0 / 503.3 / 622.2 → 1.1 / 3.3 / 44.0 | 16.7 / 50.0 / 133.4 → 16.7 / 450.1 / 699.9 → 16.7 / 16.7 / 50.0 | 46 → 114 → 0 |
| Phone | 4,349 / 4,758 → 10,822 / 11,327 → 1,533 / 1,538 | 9.2 / 16.1 / 36.0 → 24.3 / 79.9 / 96.4 → 1.6 / 2.2 / 21.2 | 3.3 / 47.6 / 70.5 → 83.2 / 522.1 / 601.8 → 1.0 / 2.6 / 37.9 | 16.7 / 50.0 / 150.0 → 16.7 / 450.0 / 683.4 → 16.7 / 16.7 / 33.4 | 51 → 111 → 0 |

**Leaving and returning three times.** 12 returns, each of which draws the whole reply so far.

| | Main thread busy, ms | One event, ms | Return to shown, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Desktop | 4,500 / 4,527 → 10,635 / 11,449 → 1,952 / 2,312 | 8.4 / 14.6 / 24.6 → 23.3 / 78.4 / 115.6 → 1.6 / 2.9 / 28.3 | 77.2 / 97.1 / 97.1 → 88.1 / 119.9 / 119.9 → 80.2 / 102.3 / 102.3 | 16.7 / 50.1 / 133.4 → 16.7 / 433.3 / 666.6 → 16.7 / 16.8 / 66.8 | 54 → 123 → 12 |
| Phone | 4,529 / 4,948 → 10,145 / 10,531 → 1,825 / 2,087 | 9.4 / 17.2 / 34.2 → 16.2 / 77.1 / 91.2 → 1.5 / 2.4 / 22.8 | 104.6 / 163.3 / 163.3 → 145.3 / 377.7 / 377.7 → 78.6 / 98.8 / 98.8 | 16.7 / 66.7 / 183.4 → 16.7 / 366.7 / 633.4 → 16.7 / 16.8 / 66.7 | 73 → 112 → 12 |

Drawing 500 such paragraphs at once took 17 ms on the base, 110 ms on `183c2b1` and 21 ms on the head (development build,
medians of 5 runs of 10 draws). So a first draw with very many blocks still costs a few milliseconds more than on the base.
`src/lib/markdownStreaming.mounted.svelte.test.ts` counts the lookups, the paragraphs linked and the calls to the sanitizer.

### The other workloads

Warm pages.

**Tool runs** (60 tool runs). 720 events, 485–493 frames per build and row.

| | Main thread busy, ms | One event, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 481 / 489 → 436 / 477 | 0.5 / 1.1 / 2.1 → 0.5 / 1.0 / 2.0 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Desktop, worker | 439 / 452 → 465 / 470 | 0.6 / 0.9 / 1.4 → 0.6 / 0.9 / 3.2 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, project | 428 / 503 → 391 / 460 | 0.6 / 1.2 / 2.8 → 0.6 / 1.1 / 2.4 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Phone, worker | 428 / 482 → 404 / 424 | 0.7 / 1.1 / 1.8 → 0.7 / 1.0 / 1.8 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |

**Notifications** (60 notifications). 480 events, 244–254 frames per build and row.

| | Main thread busy, ms | One event, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 209 / 230 → 213 / 221 | 0.5 / 1.1 / 1.4 → 0.5 / 1.0 / 1.3 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Desktop, worker | 308 / 312 → 300 / 311 | 0.7 / 1.3 / 2.4 → 0.8 / 1.3 / 3.4 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, project | 206 / 221 → 206 / 255 | 0.5 / 1.1 / 1.9 → 0.5 / 1.1 / 1.7 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Phone, worker | 277 / 316 → 257 / 316 | 0.8 / 1.6 / 2.7 → 0.8 / 1.4 / 2.4 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |

**Loading older history** (five pages). 20 clicks, 236–249 frames per build and row.

| | Main thread busy, ms | Click to shown, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 235 / 257 → 222 / 230 | 189.9 / 220.6 / 221.7 → 185.4 / 215.9 / 217.9 | 16.7 / 16.8 / 50.0 → 16.7 / 16.8 / 49.9 | 6 → 5 |
| Desktop, worker | 386 / 428 → 407 / 446 | 207.5 / 219.1 / 222.2 → 206.7 / 216.8 / 226.8 | 16.7 / 33.4 / 50.1 → 16.7 / 33.3 / 50.0 | 3 → 2 |
| Phone, project | 236 / 305 → 231 / 280 | 185.6 / 234.0 / 259.7 → 184.2 / 230.7 / 232.3 | 16.7 / 16.8 / 83.3 → 16.7 / 16.8 / 50.0 | 6 → 8 |
| Phone, worker | 390 / 459 → 407 / 447 | 210.6 / 221.2 / 260.0 → 210.9 / 222.8 / 226.4 | 16.7 / 33.3 / 83.3 → 16.7 / 33.3 / 50.1 | 6 → 5 |

**Scrolling back in expanded history** (60 wheel notches). 240 wheel events, 366–379 frames per build and row.

| | Main thread busy, ms | Input delay, ms | Input to paint, ms | Frame gap, ms |
|---|---|---|---|---|
| Desktop, project | 193 / 231 → 186 / 195 | 21.8 / 38.4 / 39.4 → 21.8 / 38.6 / 39.5 | 25.1 / 41.4 / 44.6 → 24.6 / 41.4 / 44.0 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 |
| Desktop, worker | 237 / 242 → 240 / 273 | 25.8 / 38.6 / 39.3 → 25.4 / 38.5 / 39.0 | 29.2 / 42.7 / 44.6 → 29.4 / 42.8 / 45.8 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 |
| Phone, project | 182 / 210 → 185 / 239 | 21.9 / 38.5 / 39.6 → 21.7 / 38.4 / 39.2 | 24.6 / 40.9 / 43.6 → 24.5 / 41.2 / 42.7 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 |
| Phone, worker | 240 / 270 → 220 / 249 | 21.9 / 38.5 / 39.4 → 22.0 / 38.4 / 39.8 | 25.5 / 41.7 / 43.8 → 25.8 / 41.7 / 44.0 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 |

**A reply in expanded history** (3,000 characters). 312 events, 288–293 frames per build and row.

| | Main thread busy, ms | One event, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 710 / 881 → 395 / 412 | 2.9 / 7.6 / 19.4 → 1.0 / 1.7 / 8.4 | 16.7 / 16.7 / 33.3 → 16.7 / 16.7 / 16.8 | 1 → 0 |
| Desktop, worker | 687 / 706 → 437 / 455 | 2.6 / 4.0 / 7.5 → 0.9 / 1.8 / 9.4 | 16.7 / 16.7 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Phone, project | 634 / 678 → 378 / 416 | 2.8 / 4.4 / 13.8 → 1.0 / 1.6 / 9.5 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Phone, worker | 744 / 878 → 430 / 467 | 2.9 / 6.1 / 7.7 → 1.0 / 1.6 / 7.6 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |

**Returning to the newest message** (ten jumps from the oldest loaded message). 40 jumps, 276–278 frames per build and row.

| | Main thread busy, ms | Jump to shown, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 204 / 230 → 181 / 188 | 20.6 / 22.0 / 23.7 → 20.1 / 20.6 / 21.5 | 16.7 / 16.8 / 16.8 → 16.7 / 16.7 / 16.8 | 0 → 0 |
| Desktop, worker | 215 / 228 → 209 / 229 | 21.0 / 21.5 / 22.4 → 21.0 / 21.7 / 25.3 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, project | 158 / 162 → 170 / 183 | 19.8 / 20.6 / 21.9 → 20.0 / 22.0 / 22.3 | 16.7 / 16.8 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |
| Phone, worker | 202 / 218 → 185 / 226 | 20.8 / 21.6 / 21.8 → 20.6 / 23.1 / 24.1 | 16.7 / 16.7 / 16.8 → 16.7 / 16.8 / 16.8 | 0 → 0 |

**Switching mid-reply** (leaving and returning three times during 9,000 characters). 912 events, 821–869 frames per build and row.

| | Main thread busy, ms | One event, ms | Return to shown, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|---|
| Desktop, project | 2,633 / 2,752 → 969 / 974 | 5.2 / 9.7 / 19.7 → 1.1 / 1.7 / 12.1 | 33.6 / 40.3 / 40.3 → 28.3 / 34.3 / 34.3 | 16.7 / 16.8 / 33.4 → 16.7 / 16.7 / 16.8 | 1 → 0 |
| Desktop, worker | 2,536 / 2,620 → 1,022 / 1,037 | 5.1 / 8.9 / 16.1 → 1.1 / 1.6 / 9.9 | 31.1 / 37.0 / 37.0 → 28.8 / 35.2 / 35.2 | 16.7 / 16.8 / 33.4 → 16.7 / 16.7 / 33.4 | 0 → 0 |
| Phone, project | 2,563 / 2,595 → 1,159 / 1,254 | 5.1 / 8.9 / 27.8 → 1.3 / 2.1 / 18.5 | 41.9 / 58.7 / 58.7 → 31.8 / 38.0 / 38.0 | 16.7 / 16.8 / 50.0 → 16.7 / 16.8 / 33.4 | 1 → 0 |
| Phone, worker | 2,632 / 2,792 → 1,057 / 1,226 | 5.1 / 12.1 / 18.3 → 1.1 / 1.8 / 12.0 | 37.8 / 58.1 / 58.1 → 27.9 / 41.6 / 41.6 | 16.7 / 16.8 / 100.0 → 16.7 / 16.8 / 50.1 | 7 → 0 |

**Finishing offscreen** (leaving during 9,000 characters, whose end arrives in the other chat, and returning). 916 events, 904–1,063 frames per build and row.

| | Main thread busy, ms | One event, ms | Frame gap, ms | Long tasks |
|---|---|---|---|---|
| Desktop, project | 2,611 / 2,740 → 971 / 1,081 | 4.9 / 9.5 / 16.8 → 1.1 / 1.7 / 3.7 | 16.7 / 16.8 / 66.8 → 16.7 / 16.8 / 50.0 | 0 → 1 |
| Desktop, worker | 2,574 / 2,727 → 967 / 1,045 | 4.9 / 9.5 / 18.9 → 1.0 / 1.6 / 6.0 | 16.7 / 16.8 / 50.0 → 16.7 / 16.8 / 33.4 | 0 → 0 |
| Phone, project | 2,512 / 2,647 → 1,063 / 1,122 | 4.9 / 9.1 / 18.0 → 1.2 / 1.9 / 3.0 | 16.7 / 16.8 / 49.9 → 16.7 / 16.8 / 33.4 | 1 → 0 |
| Phone, worker | 2,611 / 2,721 → 983 / 1,086 | 5.1 / 9.1 / 15.2 → 1.1 / 1.9 / 2.7 | 16.7 / 16.8 / 33.4 → 16.7 / 16.7 / 50.0 | 0 → 2 |

Only the parts in which a reply arrives changed. For the rest:

- Loading older history in a worker chat has leaned slower in some runs, also here. An earlier version of this change was
  compared with two copies of the base over 22 runs. It gave 209 against 206 ms on average from click to shown. If there is
  a cost, it is a few milliseconds per page of history.
- Retained memory (9.1–10.8 MB of JavaScript heap) differed by at most 0.2 MB, in both directions. DOM nodes
  and event listeners are the same.

Not improved: a reply that is one single block. It still redraws whole, because the block is the unit. Desktop project chat,
main thread busy (median / slowest run): 1,747 / 1,783 → 1,769 / 1,778 ms for a code block and
4,032 / 4,259 → 4,200 / 4,361 ms for a list. The runs overlap, so 4 are too few to rule out a cost of a few percent.
The whole text is also still parsed each time, since later text can change earlier blocks.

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
