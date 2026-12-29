# Measuring busy projects

`scripts/bench-refresh.mjs` compares two production builds of the front end while many workers are active. It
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
# Processor time, for the same three links
node scripts/bench-refresh.mjs "$S/base" "$S/head" --trials 5 --cpu --link slow
node scripts/bench-refresh.mjs "$S/base" "$S/head" --trials 5 --cpu --link slow --http2
node scripts/bench-refresh.mjs "$S/base" "$S/head" --trials 5 --cpu --link fast
git worktree remove --force "$S/src"
```

Run it with nothing else going on, one command at a time (5 to 8 minutes each). `--json` keeps every sample.

- **Data:** 12 projects, 400 workers of which 12 are active (one page of the worker list, so every row can be checked), 400 messages per project chat. The worker list
  is about 1 MB, mostly task texts of 1,800 characters.
- **Load:** 13.5 seconds of 30 worker events a second. One in 25 changes a status, the rest are activity.
- **Browsing:** during the load a project is clicked every second: six for the first time, then A, B, A, C, A, D
  among them. Its newest message is sent 100 ms before. The visit ends with the frame in which that message is on
  screen: laid out, inside the window and not covered. One that the next click overtakes counts as 1000 ms.
- **Afterwards:** the last update of the burst, then two single ones, each at a fixed time.
- **Same work for both:** all events, messages and clicks follow one schedule fixed in advance, whatever the
  build does with them. The trial fails if the events differ from the other trials', or a step can't keep to it.
- **Times in the data:** history is older than the load, and each change is newer than the one before.
- **Processor time:** measured with `--cpu` in trials of their own, because looking at every frame for the message
  costs time too, and more for a build that shows it later. The same events and clicks, nothing added to the page.
  The window opens right before the first event. It closes when the load ends, and again 6.5 seconds later, when
  the reads a slow link still owed have arrived. Both are the same length for both builds, by Chromium's clock.
- **Checks:** after each update every worker row must match the server in status and activity, and at the end in
  order too, or the trial fails.
- **Links:** `fast` is localhost as it is. `slow` is Chromium's throttling at 20 Mbit/s with 40 ms latency.
- **Order:** builds take turns going first. The first pair is warmup and isn't counted.

The tests in `src/lib/workerRefresh.test.ts` and `workerRefresh.remote.test.ts` hold the behaviour in place without measuring time.

## On the redesigned interface

Base `f868e63` (v0.2.0), head: the same change carried over to it. One trial per build on the slow HTTP/1.1 link with 12 active
workers, so only the counts are firm. Every cell is base → head.

| Measure | n per build | Slow, HTTP/1.1 |
|---|---|---|
| Worker list reads | 1 | 36 → 15 |
| Worker list MB | 1 | 34.9 → 14.6 |
| Most worker list reads at once | 1 | 11 → 1 |
| Last update of the burst shown, ms | 1 | 2293 → 563 |
| First visit, median / slowest ms | 6 | 229 / 700 → 133 / 150 |
| Return visit, median ms | 6 | 47 → 50 |
| One update while quiet, median ms | 2 | 759 → 764 |

One rule differs from the result below. The redesign brought its own: an answer asked for before a lost connection never counts,
because it may miss what changed meanwhile. That rule won. So if Remote reconnects again and again while each answer takes
longer than the connection lasts, the rows stay marked as out of date until one read gets through. A read that a gap
overtook is cancelled and frees its place. The wait for an unanswered read never grows beyond 10 minutes.

## Result: worker list refresh

Measured before the redesign, with 30 active workers.


Base `afa015e`, head `64b4540`, the last commit that changes the app, Chromium in a 4-core cloud container, 5 trials per build, each with the same 420
events (417 with `--cpu`, which leaves out the three updates at the end). Every cell is base → head. With 5 or 10
samples the p95 is simply the worst one.

| Measure | n per build | Slow, HTTP/1.1 | Slow, HTTP/2 | Fast, HTTP/1.1 |
|---|---|---|---|---|
| Worker list reads, median | 5 | 36 → 15 | 41 → 15 | 41 → 15 |
| Worker list MB, median | 5 | 34.9 → 14.6 | 39.8 → 14.6 | 39.8 → 14.6 |
| Most worker list reads at once | 5 | 10 → 1 | 15 → 1 | 1 → 1 |
| Last update of the burst shown, median ms | 5 | 2362 → 561 | 3425 → 564 | 200 → 127 |
| Last update of the burst shown, p95 ms | 5 | 2377 → 566 | 3463 → 573 | 296 → 130 |
| First visit, median ms | 30 | 246 → 131 | 200 → 130 | 62 → 63 |
| First visit, p95 ms | 30 | 702 → 165 | 255 → 163 | 100 → 99 |
| Return visit, median ms | 30 | 50 → 51 | 50 → 48 | 51 → 50 |
| Return visit, p95 ms | 30 | 63 → 64 | 56 → 63 | 79 → 70 |
| One update while quiet, median ms | 10 | 766 → 767 | 766 → 772 | 332 → 331 |
| Main thread during the load, median ms | 5 | 2099 → 1811 | 1910 → 1767 | 1353 → 1317 |
| Main thread until settled, median ms | 5 | 2504 → 1860 | 2302 → 1815 | 1372 → 1348 |
| Script during the load, median ms | 5 | 459 → 515 | 463 → 514 | 476 → 491 |
| Script until settled, median ms | 5 | 483 → 522 | 485 → 522 | 481 → 498 |

On HTTP/1.1 one of the base's 30 first visits was overtaken by the next click. The head had none.

The worker list was read again on a fixed timer after any worker event, even while earlier reads were still on
their way. On the slow link they piled up, and a chat being opened waited behind them.

What it doesn't show, and what got worse:

- **On the fast link nothing a user would notice changed**, only the number of reads. The last update always falls
  at the same point of the 300 ms timer there, so its small difference says little.
- Script time during the load rose 3 to 12 %: activity is still shown when no read is due, which costs a little each
  time. The main thread as a whole had less to do until settled, by 21 to 26 % on the slow links and 2 % on the fast.
- Return visits come from the cache and didn't get faster.
- A change that sends no event at all used to appear with the next activity, within about 0.3 s. It can now
  take up to 3.3 s, the longest that activity goes without a full read.
- An update that needs a read and arrives while one is under way now waits for that one first.
- While reads fail, the next is up to 8 s away, also when an event comes in. A Remote reconnect ends that wait.
- At most four reads are under way, across reconnects too: a request counts until it has really ended. When all four
  go without an answer, the oldest is given up after a minute, and after twice as long each further time, so that
  a slow reply still gets through. The price: if requests are really lost and Remote doesn't reconnect, the tries
  come further and further apart. After one very slow reply, the next lost request is also noticed later.
- Every Remote reconnect now reads the list once, because an update may have been missed.
- The benchmark has no lost requests, reconnects or replies slower than a few seconds. Only the tests cover those.
- The desktop app can't end a call to Rust. If four calls there never return, the list isn't read again until one does.
- **It says nothing about the desktop app's speed.** That is WebKitGTK over Tauri, and reads there also cost
  SQLite and Rust time that the synthetic server doesn't have.
- How much a real project gains depends on its share of activity events and the length of its task texts.
  Both are assumptions here.

Earlier versions of this page had other numbers. The first benchmark clicked again only once a visit was done, so a
slower build got more events, it gave new messages older times than the history, and it counted text that wasn't
necessarily on screen. The second counted processor time from before the load began, and its own looking at every
frame with it.
