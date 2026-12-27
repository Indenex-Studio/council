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
node scripts/chat-profile.mjs --build base=/tmp/base --build head=/tmp/head --trials 4 --only stream
node scripts/chat-profile.mjs --build base=/tmp/base --build head=/tmp/head --only tools --only notes --only older --only switch
```

- Builds alternate and swap who goes first. Each run is a fresh page, after one discarded run per build and a
  short warm-up reply. First and later visits to a chat are reported apart.
- `desktop` is 1440 × 900 through the desktop's IPC code. `phone` is 390 × 844 through Council Remote's code.
- Each chat has 1,200 items. A reply arrives as 40 characters every 16 ms while real key presses go to the message box.
- The run stops with an error if the finished reply differs from the streamed text, a draft loses a character,
  older messages move the row being read, or the page throws.
- `--reply code` and `--reply list` stream one single growing block. `--cpuprofile file` lists the functions that take
  the time (build with `--minify false` for names). `--json file` keeps every sample.
- To tell a small difference from noise, pass a copy of the base as a third build.

The numbers describe Chromium in that container. The desktop window uses WebKitGTK and real IPC, and a real phone is
slower, so they say which build does less work and nothing about the speed anyone will see.

`scripts/bench-chat.mjs` is older and narrower: it times queries and Markdown in Node without a browser.

## Redrawing only the changed blocks of a reply (December 2026)

Base `afa015e`, head `619cbfb`. Chromium 159, Node 22.24, 4 × Xeon 2.10 GHz, no throttling.

A profile of the base showed one costly part. Every few words, the whole reply was sanitized, searched for
thread names and rebuilt, so the cost grew with the reply's length. Tool runs, notifications, paging and scrolling
back were cheap, and were left alone.

A 16,000-character reply, 4 runs per build. Totals are medians per run; the rest is median / 95th percentile over
1,612 events, about 1,300–1,560 frames and 250–276 key presses per build:

| | Main thread busy | Handling one event | Frame gap | Key to paint | Long tasks |
|---|---|---|---|---|---|
| Desktop, project | 4,918 → 1,685 ms | 7.2 / 12.7 → 1.2 / 1.9 ms | 16.7 / 33.4 → 16.7 / 16.7 ms | 17.6 / 55.3 → 12.7 / 20.0 ms | 26 → 0 |
| Desktop, worker | 4,932 → 1,712 ms | 6.8 / 11.3 → 1.2 / 1.8 ms | 16.7 / 33.3 → 16.7 / 16.7 ms | 17.4 / 49.6 → 12.8 / 18.8 ms | 6 → 0 |
| Phone, project | 4,807 → 1,533 ms | 6.8 / 12.1 → 1.3 / 2.0 ms | 16.7 / 16.8 → 16.7 / 16.7 ms | 15.7 / 43.7 → 12.6 / 19.0 ms | 18 → 0 |
| Phone, worker | 4,896 → 1,342 ms | 7.2 / 12.5 → 1.2 / 1.8 ms | 16.7 / 16.8 → 16.7 / 16.7 ms | 16.5 / 44.4 → 12.4 / 18.7 ms | 17 → 0 |

Leaving and returning three times during a reply (3 runs): 2,319 → 877 and 2,228 → 838 ms busy on the desktop
(project, worker), 1,745 → 803 and 1,750 → 883 ms on the phone.

Unchanged:

- Retained memory (8.1–9.3 MB of JavaScript heap), DOM nodes and event listeners.
- First and later visits to a chat, and loading older messages.
- Tool runs, notifications and scrolling back. Three runs suggested up to 25% more work in some of these. Repeating
  two of the cases with 8–10 runs and a second copy of the base put the head within the difference between the two copies.

Not improved: a reply that is one single block. It still redraws whole, because the block is the unit. Two runs each
gave 1,598 → 1,698 ms for a code block and 4,033 → 4,068 ms for a list, too few to tell apart from noise.
The whole text is also still parsed each time, since later text can change earlier blocks.
