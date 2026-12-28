# Measuring busy projects

`scripts/bench-refresh.mjs` compares two production builds of the front end while 30 workers are active. It
opens each build in headless Chromium the way Council Remote does, against a synthetic Council on localhost,
and counts requests at that server. It uses no real accounts, projects or models.

```bash
S=$(mktemp -d)
git worktree add "$S/src" <base commit> && ln -s "$PWD/node_modules" "$S/src/node_modules"
(cd "$S/src" && npx vite build --outDir "$S/base")
npx vite build --outDir "$S/head"
node scripts/bench-refresh.mjs "$S/base" "$S/head" --trials 5 --link slow          # HTTP/1.1
node scripts/bench-refresh.mjs "$S/base" "$S/head" --trials 5 --link slow --http2
node scripts/bench-refresh.mjs "$S/base" "$S/head" --trials 5 --link fast
git worktree remove --force "$S/src"
```

Run it with nothing else going on, one command at a time (about 8 minutes each). `--json` keeps every sample.

- **Data:** 12 projects, 400 workers of which 30 are active, 400 messages per project chat. The worker list
  is about 1 MB, mostly task texts of 1,800 characters.
- **Load:** 13.5 seconds of 30 worker events a second. One in 25 changes a status, the rest are activity.
- **Browsing:** during the load a project is clicked every second: six for the first time, then A, B, A, C, A, D
  among them. Its newest message is sent 100 ms before. The visit ends with the frame in which that message is on
  screen: laid out, inside the window and not covered. One that the next click overtakes counts as 1000 ms.
- **Afterwards:** the last update of the burst, then two single ones, each at a fixed time.
- **Same work for both:** all events, messages and clicks follow one schedule fixed in advance, whatever the
  build does with them. The trial fails if the events differ from the other trials', or a step can't keep to it.
- **Times in the data:** history is older than the load, and each change is newer than the one before.
- **Checks:** after each update every worker row must match the server in status and activity, and at the end in
  order too, or the trial fails.
- **Links:** `fast` is localhost as it is. `slow` is Chromium's throttling at 20 Mbit/s with 40 ms latency.
- **Order:** builds take turns going first. The first pair is warmup and isn't counted.

The tests in `src/lib/workerRefresh.test.ts` hold the behaviour in place without measuring time.

## Result: worker list refresh

Base `afa015e`, head `6595105`, Chromium in a 4-core cloud container, 5 trials per build, each with the same 420
events. Every cell is base → head. With 5 or 10 samples the p95 is simply the worst one.

| Measure | n per build | Slow, HTTP/1.1 | Slow, HTTP/2 | Fast, HTTP/1.1 |
|---|---|---|---|---|
| Worker list reads, median | 5 | 36 → 15 | 40 → 15 | 41 → 15 |
| Worker list MB, median | 5 | 34.9 → 14.6 | 38.8 → 14.6 | 39.8 → 14.6 |
| Most worker list reads at once | 5 | 11 → 1 | 14 → 1 | 1 → 1 |
| Last update of the burst shown, median ms | 5 | 2331 → 564 | 3420 → 561 | 165 → 129 |
| Last update of the burst shown, p95 ms | 5 | 2347 → 565 | 3430 → 568 | 233 → 132 |
| First visit, median ms | 30 | 232 → 130 | 201 → 132 | 65 → 65 |
| First visit, p95 ms | 30 | over 950 → 154 | 251 → 152 | 102 → 100 |
| Return visit, median ms | 30 | 51 → 51 | 53 → 49 | 53 → 53 |
| Return visit, p95 ms | 30 | 58 → 67 | 57 → 55 | 68 → 70 |
| One update while quiet, median ms | 10 | 765 → 767 | 770 → 764 | 334 → 333 |
| Main thread busy, median % | 5 | 15.3 → 13.3 | 13.7 → 12.2 | 10.3 → 10.2 |
| Script time, median ms | 5 | 450 → 524 | 476 → 504 | 489 → 513 |

On HTTP/1.1 2 of the base's 30 first visits were overtaken by the next click, so its real p95 is above
950 ms. The head had none.

The worker list was read again on a fixed timer after any worker event, even while earlier reads were still on
their way. On the slow link they piled up, and a chat being opened waited behind them.

What it doesn't show, and what got worse:

- **On the fast link nothing a user would notice changed**, only the number of reads. The last update always falls
  at the same point of the 300 ms timer there, so its small difference says little.
- Script time rose 5 to 16 %, although the main thread was busy no longer overall. Activity is still shown when no
  read is due, which costs a little each time.
- Return visits come from the cache and didn't get faster. On slow HTTP/1.1 their p95 rose by 9 ms, with the
  slowest at 86 instead of 60 ms, and the same median. These samples can't tell a small cost from noise.
- A change that sends no event at all used to appear with the next activity, within about 0.3 s. It can now
  take up to 3.3 s, the longest that activity goes without a full read.
- An update that needs a read and arrives while one is under way now waits for that one first.
- While reads fail, the next is up to 8 s away, also when an event comes in. A Remote reconnect ends that wait.
- At most four reads are under way. If three never get any answer at all, events cause no more until one ends or
  the connection reports an error. Reads that somebody asks for still have the fourth.
- **It says nothing about the desktop app's speed.** That is WebKitGTK over Tauri, and reads there also cost
  SQLite and Rust time that the synthetic server doesn't have.
- How much a real project gains depends on its share of activity events and the length of its task texts.
  Both are assumptions here.

An earlier version of this page had other numbers. That benchmark clicked again only once a visit was done, so a
slower build got more events, it gave new messages older times than the history, and it counted text that wasn't
necessarily on screen.
