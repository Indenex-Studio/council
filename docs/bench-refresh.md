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

Run it with nothing else going on, one command at a time (about 3 minutes each). `--json` keeps every sample.

- **Data:** 12 projects, 400 workers of which 30 are active, 400 messages per project chat. The worker list
  is about 1 MB, mostly task texts of 1,800 characters.
- **Load:** 8 seconds of 30 worker events a second. One in 25 changes a status, the rest are activity.
- **Browsing:** during the load, six first visits and then six return visits (A, B, A, C, A, D). A visit ends
  when that project's newest message, sent just before, is on screen.
- **Checks:** after the load every worker row must match the server in status, activity and order, or the
  trial fails.
- **Links:** `fast` is localhost as it is. `slow` is Chromium's throttling at 20 Mbit/s with 40 ms latency.
- **Order:** builds take turns going first. The first pair is warmup and isn't counted.

The tests in `src/lib/workerRefresh.test.ts` hold the behaviour in place without measuring time.

## Result: worker list refresh

Base `afa015e`, Chromium in a 4-core cloud container, 5 trials per build. Every cell is base → head. With 5
samples the p95 is simply the worst one.

| Measure | n per build | Slow, HTTP/1.1 | Slow, HTTP/2 | Fast, HTTP/1.1 |
|---|---|---|---|---|
| Worker list reads, median | 5 | 28 → 9 | 27 → 9 | 25 → 9 |
| Worker list MB, median | 5 | 27.2 → 8.7 | 26.2 → 8.7 | 24.3 → 8.7 |
| Most worker list reads at once | 5 | 10 → 1 | 12 → 1 | 1 → 1 |
| Last update of the burst shown, median ms | 5 | 2247 → 551 | 2596 → 531 | 223 → 246 |
| Last update of the burst shown, p95 ms | 5 | 2401 → 741 | 2930 → 581 | 308 → 317 |
| First visit, median ms | 30 | 220 → 120 | 192 → 119 | 49 → 47 |
| First visit, p95 ms | 30 | 1012 → 151 | 228 → 145 | 86 → 91 |
| Return visit, median ms | 30 | 38 → 38 | 39 → 39 | 37 → 38 |
| Return visit, p95 ms | 30 | 46 → 43 | 50 → 59 | 45 → 56 |
| One update while quiet, median ms | 20 | 747 → 747 | 746 → 747 | 314 → 314 |
| Main thread busy, median % | 5 | 16.6 → 14.2 | 16.9 → 13.5 | 14.5 → 12.9 |

The worker list was read again on a fixed timer after any worker event, even while earlier reads were still on
their way. On the slow link they piled up, and a chat being opened waited behind them.

What it doesn't show, and what got worse:

- **On the fast link nothing a user would notice changed**, only the number of reads and slightly less work.
- Return visits come from the cache. Their p95 was 9 to 11 ms higher in two of the three runs, with the
  same medians. That may be noise; these samples can't rule out a small cost.
- The worst total of long main-thread tasks was higher on the fast link (62 → 116 ms) and HTTP/2 (163 → 225 ms),
  with equal medians.
- A change that sends no event at all used to appear with the next activity, within about 0.3 s. It can now
  take up to 3.3 s, the longest that activity goes without a full read.
- An update that needs a read and arrives while one is under way now waits for that one first.
- **It says nothing about the desktop app's speed.** That is WebKitGTK over Tauri, and reads there also cost
  SQLite and Rust time that the synthetic server doesn't have.
- How much a real project gains depends on its share of activity events and the length of its task texts.
  Both are assumptions here.
