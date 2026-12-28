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

`node scripts/bench-startup.mjs head=$B/head --check` times nothing. It holds the highlighter back, double-clicks
a word in 60 awkward files (form feeds, line ends or control characters at the start, every 16-bit character,
HTML) and fails unless the text is exact before and after colouring, the word is still selected and nothing but
colour spans was added.

**What it can't show:** how fast the desktop app is. It measures the Council Remote page in Chromium. The
desktop window uses WebKitGTK, Tauri IPC and files built into the app, and a phone has another processor
and browser. The real backend also has more work to do than the stand-in.

There is no time limit in the tests, because times vary between machines. `src/lib/startupBundle.test.ts`
instead checks the production build: highlight.js and three.js must not be in the startup script.

## Loading the syntax highlighter later

Base `afa015e47d5ddbfa2a7ae506106873cc41c8487a`, head `7c17f5398e68099c45be7ba8ad38d19056ea817e`, 28 December
2026, Chromium 159, 4 cores of a 2.1 GHz Xeon.

The startup script was one file of 850 kB. highlight.js was 167 kB of it, and also ran for about 11 ms at each
start, though only code previews use it. It is now loaded by the first code preview, which shows the text
straight away and adds the colours when they arrive. Times are ms, median / 95th percentile.

Full speed, 30 rounds:

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 187.6 / 219.5 | 167.2 / 198.5 | -24.2 [-30.1, -17.3] |
| Project chat usable | 328.2 / 353.7 | 307.1 / 339.4 | -16.3 [-34.1, -1.7] |
| Long tasks over 50 ms | 68.5 / 88.7 | 58.5 / 70.2 | -12.5 [-20.0, -7.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 110.9 / 126.5 | 29.9 / 143.6 | -82.9 [-86.7, -14.6] |
| Code file, 1st open: colours | 111.1 / 126.5 | 141.5 / 167.0 | +29.1 [+27.2, +34.1] |
| Code file, 2nd open: text | 105.9 / 113.8 | 105.1 / 117.6 | -0.6 [-4.5, +3.8] |
| Code file, 2nd open: colours | 106.0 / 113.8 | 105.1 / 117.6 | -0.6 [-4.6, +3.9] |

| warm | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 156.1 / 178.2 | 142.8 / 165.2 | -13.5 [-20.1, -5.7] |
| Project chat usable | 286.1 / 312.8 | 276.6 / 304.5 | -11.8 [-18.4, -2.2] |
| Long tasks over 50 ms | 52.5 / 65.0 | 43.0 / 56.1 | -6.0 [-13.0, -3.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 112.4 / 145.8 | 124.8 / 137.3 | +3.1 [-79.1, +13.1] |
| Code file, 1st open: colours | 112.5 / 145.8 | 129.8 / 140.8 | +15.9 [+11.5, +21.4] |
| Code file, 2nd open: text | 104.8 / 146.2 | 101.4 / 114.4 | -0.1 [-7.7, +4.2] |
| Code file, 2nd open: colours | 104.9 / 146.3 | 101.4 / 114.4 | -0.1 [-7.7, +4.2] |

Remote on a slow device (`--cpu 4 --net 10,40`), 15 rounds:

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 1386.4 / 1434.2 | 1174.2 / 1291.5 | -207.4 [-225.0, -180.0] |
| Project chat usable | 2068.6 / 2304.6 | 1869.6 / 2205.2 | -207.0 [-270.3, -106.2] |
| Long tasks over 50 ms | 589.0 / 813.1 | 533.0 / 882.6 | -59.0 [-82.0, +33.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 568.6 / 819.0 | 162.0 / 182.7 | -406.3 [-436.6, -394.7] |
| Code file, 1st open: colours | 568.7 / 819.1 | 836.5 / 875.5 | +256.7 [+229.6, +276.5] |
| Code file, 2nd open: text | 495.3 / 613.5 | 503.4 / 596.7 | +18.2 [+5.8, +37.2] |
| Code file, 2nd open: colours | 495.3 / 613.8 | 503.4 / 596.8 | +18.3 [+6.0, +37.2] |

| warm | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 456.1 / 495.3 | 438.5 / 523.4 | -16.0 [-34.8, +19.5] |
| Project chat usable | 1073.1 / 1260.8 | 1072.6 / 1185.8 | -20.9 [-80.6, +11.7] |
| Long tasks over 50 ms | 482.0 / 619.9 | 461.0 / 515.4 | -42.0 [-61.0, +1.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 554.1 / 836.2 | 156.8 / 309.0 | -397.7 [-402.4, -384.6] |
| Code file, 1st open: colours | 554.5 / 836.3 | 646.2 / 716.2 | +86.0 [+44.4, +104.6] |
| Code file, 2nd open: text | 493.3 / 551.3 | 505.6 / 645.5 | +7.6 [-18.1, +58.6] |
| Code file, 2nd open: colours | 493.3 / 551.3 | 505.6 / 645.5 | +7.5 [-18.0, +58.6] |

- **Better:** a cold start. The project chat is usable about 16 ms sooner at full speed and 210 ms sooner on
  the slow device.
- **Warm starts:** 12 ms sooner at full speed in this run and nothing reliable on the slow device. Two earlier
  runs of this change showed 5 ms and no reliable gain at full speed, so expect little.
- **Worse:** the colours of the first code file in a session come later, by about 29 ms cold and 16 ms warm at
  full speed, and 260 ms and 90 ms on the slow device. There the text is readable about 400 ms sooner. At full
  speed the text was sooner in the cold run only. The second code file was 18 ms slower in the cold run on the
  slow device, which the run before this one didn't show, and unchanged elsewhere.

Colouring replaces the text on screen, so it keeps what is selected and waits for the end of a drag. NUL
characters show as U+FFFD, because HTML would drop them from the coloured text.

Also tried and left out: loading 14 views (Settings, Board, Knowledge and so on) when first opened. It takes
another 187 kB out of the startup script. In 6 rounds, before the benchmark was corrected, it saved roughly
190 ms more on a cold start on the slow device, but nothing clear on a warm one. Each view would then wait for
a download the first time, and couldn't open at all in a Remote page left open while Council updated, since
the old files are gone.

Not changed, but visible in the profile of the same start: formatting reply times (`src/lib/replyTime.ts`, about
20 ms) and following the newest message (`src/lib/follow.ts`, about 16 ms). Both belong to the chat timeline.
