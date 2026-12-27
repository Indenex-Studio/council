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

Base `afa015e47d5ddbfa2a7ae506106873cc41c8487a`, head `fa80fc35494fd3282195fc2b85fc2692365cd954`, 27 December
2026, Chromium 159, 4 cores of a 2.1 GHz Xeon.

The startup script was one file of 850 kB. highlight.js was 167 kB of it, and also ran for about 11 ms at each
start, though only code previews use it. It is now loaded by the first code preview, which shows the text
straight away and adds the colours when they arrive. Times are ms, median / 95th percentile.

Full speed, 30 rounds:

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 181.4 / 205.8 | 164.1 / 193.1 | -16.5 [-23.4, -2.9] |
| Project chat usable | 306.1 / 329.9 | 293.5 / 320.3 | -16.7 [-18.5, -6.0] |
| Long tasks over 50 ms | 58.5 / 82.5 | 50.5 / 68.5 | -10.5 [-17.0, -4.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 108.6 / 122.2 | 132.3 / 147.7 | +11.8 [-83.5, +27.8] |
| Code file, 1st open: colours | 108.7 / 122.3 | 137.7 / 155.7 | +29.4 [+26.7, +32.9] |
| Code file, 2nd open: text | 99.8 / 110.2 | 103.6 / 112.6 | +3.1 [-1.7, +6.5] |
| Code file, 2nd open: colours | 99.9 / 110.2 | 103.6 / 112.8 | +3.0 [-1.7, +6.5] |

| warm | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 138.5 / 159.6 | 129.8 / 151.4 | -12.4 [-18.6, -4.9] |
| Project chat usable | 263.7 / 287.4 | 257.6 / 282.9 | -5.0 [-13.5, -1.0] |
| Long tasks over 50 ms | 44.0 / 60.2 | 39.0 / 52.0 | -5.0 [-10.0, +2.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 108.0 / 123.4 | 121.8 / 134.4 | +3.4 [-83.2, +15.0] |
| Code file, 1st open: colours | 108.0 / 123.5 | 127.8 / 136.5 | +17.7 [+15.0, +21.4] |
| Code file, 2nd open: text | 102.6 / 117.4 | 104.8 / 115.3 | +2.6 [-1.1, +7.7] |
| Code file, 2nd open: colours | 102.6 / 117.5 | 104.8 / 115.3 | +2.5 [-1.0, +7.7] |

Remote on a slow device (`--cpu 4 --net 10,40`), 15 rounds:

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 1361.8 / 1454.4 | 1157.1 / 1220.9 | -182.9 [-220.4, -156.6] |
| Project chat usable | 2001.0 / 2388.3 | 1838.7 / 1953.2 | -187.4 [-269.3, -139.9] |
| Long tasks over 50 ms | 563.0 / 863.7 | 537.0 / 655.9 | -35.0 [-73.0, -1.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 555.6 / 667.3 | 155.5 / 191.2 | -393.3 [-404.7, -382.6] |
| Code file, 1st open: colours | 556.1 / 668.2 | 809.4 / 966.8 | +244.8 [+238.8, +293.4] |
| Code file, 2nd open: text | 488.1 / 606.6 | 498.8 / 569.5 | +5.2 [-9.2, +27.2] |
| Code file, 2nd open: colours | 488.1 / 606.6 | 498.9 / 569.5 | +5.1 [-9.2, +27.9] |

| warm | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 436.1 / 505.9 | 419.6 / 468.0 | -11.9 [-35.3, +10.8] |
| Project chat usable | 1050.9 / 1229.3 | 1035.5 / 1190.6 | -15.5 [-70.7, +40.6] |
| Long tasks over 50 ms | 452.0 / 603.3 | 438.0 / 567.8 | -23.0 [-57.0, +7.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 552.9 / 619.9 | 156.7 / 298.6 | -393.8 [-437.8, -381.2] |
| Code file, 1st open: colours | 553.3 / 620.9 | 652.9 / 847.4 | +97.2 [+62.0, +119.9] |
| Code file, 2nd open: text | 488.5 / 539.5 | 501.5 / 628.8 | +9.3 [-2.0, +23.9] |
| Code file, 2nd open: colours | 488.5 / 539.5 | 501.5 / 628.8 | +9.4 [-2.0, +23.9] |

- **Better:** a cold start. The project chat is usable about 17 ms sooner at full speed and 190 ms sooner on
  the slow device.
- **Warm starts:** 5 ms sooner at full speed, barely outside the noise, and nothing reliable on the slow
  device. An earlier run of this change showed no reliable gain at full speed either, so don't count on one.
- **Worse:** the colours of the first code file in a session come later, by about 29 ms cold and 18 ms warm at
  full speed, and 245 ms and 97 ms on the slow device. There the text is readable about 390 ms sooner. At full
  speed the text is not reliably sooner. Later code files show no reliable change.

Colouring replaces the text on screen, so it keeps what is selected and waits for the end of a drag.

Also tried and left out: loading 14 views (Settings, Board, Knowledge and so on) when first opened. It takes
another 187 kB out of the startup script and saved roughly 190 ms more on a cold start on the slow device (6
rounds, before the benchmark was corrected), but nothing clear on a warm one. Each view would then wait for a download the first time, and couldn't
open at all in a Remote page left open while Council updated, since the old files are gone.

Not changed, but visible in the profile of the same start: formatting reply times (`src/lib/replyTime.ts`, about
20 ms) and following the newest message (`src/lib/follow.ts`, about 16 ms). Both belong to the chat timeline.
