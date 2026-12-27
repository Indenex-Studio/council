# Measuring startup and first use

`scripts/bench-startup.mjs` opens production builds in headless Chromium and times two things: from
opening the page until a project's chat is usable, and the first and second opening of a code file. The
backend is `src/lib/devmock.ts` without its artificial delay, plus a 40-message chat and a 600-line file.
Everything is made up; it reads no accounts or data.

```bash
npm ci
B=$(mktemp -d)
git worktree add --detach $B/src <base commit>
ln -s "$PWD/node_modules" $B/src/node_modules   # only when both commits lock the same packages
(cd $B/src && npx vite build --outDir $B/base)
npx vite build --outDir $B/head
node scripts/bench-startup.mjs base=$B/base head=$B/head                                       # about 3 minutes
node scripts/bench-startup.mjs base=$B/base head=$B/head --trials 15 --warmup 1 --cpu 4 --net 10,40   # about 4
git worktree remove --force $B/src
```

It needs Playwright with Chromium, which Claude cloud containers have and Council doesn't depend on. Run
nothing else meanwhile. `--cpu 4` slows the processor four times, `--net 10,40` is 10 Mbit/s with 40 ms
latency, and `--json <file>` keeps every sample.

- **Cold** is a new browser profile. **Warm** is the browser restarted on a profile that has opened the page
  three times, so files and compiled code can come from its cache.
- Builds take turns within a round, and every other round runs in reverse. The change is the median of the
  differences within each round, with a 95% interval. An interval that includes 0 shows no reliable change.
- Every visit also checks that the last message, a usable composer and the whole file are there, and that
  the page reported no errors.

**What it can't show:** how fast the desktop app is. It measures the Council Remote page in Chromium. The
desktop window uses WebKitGTK, Tauri IPC and files built into the app, and a phone has another processor
and browser. The real backend also has more work to do than the stand-in.

There is no time limit in the tests, because times vary between machines. `src/lib/startupBundle.test.ts`
instead checks the production build: highlight.js and three.js must not be in the startup script.

## Loading the syntax highlighter later

Base `afa015e47d5ddbfa2a7ae506106873cc41c8487a`, head `8634019df3f16a82cd432a1531952ac20b12ded5`, 27 December
2026, Chromium 159, 4 cores of a 2.1 GHz Xeon.

The startup script was one file of 850 kB. highlight.js was 167 kB of it, and also ran for about 11 ms at each
start, though only code previews use it. It is now loaded by the first code preview, which shows the text
straight away and adds the colours when they arrive. Times are ms, median / 95th percentile.

Full speed, 30 rounds:

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 177.8 / 204.3 | 159.9 / 188.2 | -16.2 [-29.9, -6.5] |
| Project chat usable | 299.2 / 353.0 | 292.9 / 317.5 | -9.8 [-17.0, -2.8] |
| Long tasks over 50 ms | 60.5 / 88.5 | 48.5 / 66.0 | -10.0 [-18.0, -6.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 683.1 / 683.1 | -166.8 [-166.8, -166.8] |
| Code file, 1st open: text | 108.0 / 137.4 | 74.5 / 129.6 | -49.1 [-84.2, +17.9] |
| Code file, 1st open: colours | 109.3 / 138.5 | 138.6 / 149.2 | +21.9 [+18.6, +27.1] |
| Code file, 2nd open: text | 95.6 / 114.4 | 100.4 / 110.5 | +4.0 [+2.0, +12.6] |
| Code file, 2nd open: colours | 96.2 / 115.5 | 101.6 / 112.0 | +4.7 [+1.0, +13.0] |

| warm | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 138.8 / 162.0 | 135.4 / 150.7 | -7.8 [-12.4, +1.4] |
| Project chat usable | 264.4 / 307.0 | 259.8 / 299.7 | -6.5 [-9.6, +6.0] |
| Long tasks over 50 ms | 42.5 / 66.4 | 39.5 / 69.3 | +1.0 [-5.0, +4.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 683.1 / 683.1 | -166.8 [-166.8, -166.8] |
| Code file, 1st open: text | 107.8 / 129.2 | 113.6 / 124.9 | +2.6 [-7.0, +7.0] |
| Code file, 1st open: colours | 108.5 / 130.0 | 116.5 / 149.6 | +8.9 [+3.9, +13.7] |
| Code file, 2nd open: text | 94.0 / 117.4 | 98.0 / 120.7 | +1.8 [-0.6, +6.4] |
| Code file, 2nd open: colours | 94.9 / 118.4 | 99.6 / 121.7 | +1.8 [-1.0, +6.4] |

Remote on a slow device (`--cpu 4 --net 10,40`), 15 rounds:

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 1378.8 / 1497.2 | 1165.7 / 1259.7 | -216.4 [-243.6, -146.7] |
| Project chat usable | 2061.0 / 2286.0 | 1845.9 / 1921.1 | -214.0 [-271.2, -181.2] |
| Long tasks over 50 ms | 595.0 / 756.9 | 539.0 / 593.1 | -53.0 [-105.0, -16.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 683.1 / 683.1 | -166.8 [-166.8, -166.8] |
| Code file, 1st open: text | 553.7 / 613.0 | 159.7 / 180.3 | -395.5 [-412.7, -392.4] |
| Code file, 1st open: colours | 564.9 / 615.8 | 822.8 / 927.6 | +244.5 [+220.1, +286.5] |
| Code file, 2nd open: text | 501.1 / 704.4 | 499.8 / 567.4 | +5.8 [-53.8, +21.8] |
| Code file, 2nd open: colours | 504.5 / 707.3 | 501.1 / 570.4 | +6.1 [-53.4, +18.3] |

| warm | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 454.4 / 531.9 | 422.0 / 469.6 | -34.7 [-56.4, -10.3] |
| Project chat usable | 1082.1 / 1270.9 | 1038.1 / 1155.8 | -21.8 [-99.7, +4.4] |
| Long tasks over 50 ms | 472.0 / 595.3 | 444.0 / 521.9 | -23.0 [-74.0, 0.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 683.1 / 683.1 | -166.8 [-166.8, -166.8] |
| Code file, 1st open: text | 570.3 / 675.6 | 163.9 / 592.2 | -395.8 [-427.2, -9.5] |
| Code file, 1st open: colours | 573.4 / 678.6 | 639.8 / 676.9 | +61.4 [+22.5, +76.3] |
| Code file, 2nd open: text | 496.9 / 758.5 | 499.5 / 681.0 | +0.6 [-35.4, +35.8] |
| Code file, 2nd open: colours | 510.6 / 773.0 | 502.6 / 682.7 | +2.8 [-34.0, +23.1] |

- **Better:** a cold start. The project chat is usable about 10 ms sooner at full speed and 210 ms sooner on
  the slow device.
- **No reliable change:** the time to a usable chat on a warm start, in both runs.
- **Worse:** the colours of the first code file in a session come later, by about 20 ms cold and 9 ms warm at
  full speed, and 240 ms and 60 ms on the slow device. There the text is readable about 400 ms sooner. At full
  speed the text is not reliably sooner. The second opening was 4 ms slower in the cold full-speed run only.

Also tried and left out: loading 14 views (Settings, Board, Knowledge and so on) when first opened. It takes
another 187 kB out of the startup script and saved roughly 190 ms more on a cold start on the slow device (6
rounds), but nothing clear on a warm one. Each view would then wait for a download the first time, and couldn't
open at all in a Remote page left open while Council updated, since the old files are gone.

Not changed, but visible in the profile of the same start: formatting reply times (`src/lib/replyTime.ts`, about
20 ms) and following the newest message (`src/lib/follow.ts`, about 16 ms). Both belong to the chat timeline.
