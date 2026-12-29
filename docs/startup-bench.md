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

## On the redesigned interface

Base `f868e63` (v0.2.0), head: the same change carried over to it. `--trials 7 --warmup 1 --cpu 4 --net 10,40`, a slow device.
The startup script went from 1,045.8 to 885.3 kB. Times are ms, median / 95th percentile.

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 1671.6 / 1730.5 | 1473.9 / 1519.9 | -158.7 [-305.1, -92.7] |
| Project chat usable | 2517.8 / 2638.7 | 2318.1 / 2489.3 | -188.3 [-489.4, +32.2] |
| Code file, 1st open: text | 584.5 / 735.5 | 160.8 / 165.9 | -423.7 [-582.7, -390.9] |
| Code file, 1st open: colours | 584.6 / 736.0 | 870.8 / 1001.9 | +256.9 [+93.8, +461.4] |

The project list is reliably sooner on a cold start. With only 7 rounds the chat isn't reliably so, and no warm start time is.
The colours of the first code file come later, as before.

Colouring now also waits for a drag that starts beside the code, not only for one that starts in it.

## Loading the syntax highlighter later

Measured before the redesign.


Base `afa015e47d5ddbfa2a7ae506106873cc41c8487a`, head `f1b5d8bea87b3cb54a68d9620a1680c73faf4db3`, 28 December
2026, Chromium 159, 4 cores of a 2.1 GHz Xeon.

The startup script was one file of 850 kB. highlight.js was 167 kB of it, and also ran for about 11 ms at each
start, though only code previews use it. It is now loaded by the first code preview, which shows the text
straight away and adds the colours when they arrive. Times are ms, median / 95th percentile.

| Built script | Base | Head |
|---|---:|---:|
| Startup script | 849,895 bytes (282,943 with gzip) | 684,220 bytes (227,398) |
| Highlighter, with the first code preview | in the startup script | 166,857 bytes (56,042) |

Council Remote sends files without compression, so the first numbers are what a phone downloads.

Full speed, 30 rounds:

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 187.0 / 212.7 | 170.6 / 210.2 | -16.6 [-23.9, +2.2] |
| Project chat usable | 314.2 / 347.8 | 295.0 / 350.0 | -14.7 [-22.5, -6.7] |
| Long tasks over 50 ms | 63.0 / 87.2 | 46.5 / 74.8 | -15.0 [-21.0, -7.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 109.5 / 121.9 | 35.9 / 141.4 | -75.1 [-86.3, +30.2] |
| Code file, 1st open: colours | 109.6 / 122.0 | 140.7 / 153.8 | +31.6 [+27.2, +34.1] |
| Code file, 2nd open: text | 104.8 / 113.3 | 106.4 / 121.7 | +4.2 [+2.1, +8.0] |
| Code file, 2nd open: colours | 104.8 / 113.3 | 106.4 / 121.8 | +4.1 [+2.1, +8.1] |

| warm | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 147.6 / 165.0 | 135.5 / 158.3 | -7.6 [-14.0, -3.1] |
| Project chat usable | 275.7 / 305.5 | 265.4 / 290.9 | -6.4 [-20.7, -2.6] |
| Long tasks over 50 ms | 46.0 / 66.1 | 38.5 / 55.2 | -8.0 [-12.0, -4.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 109.9 / 123.0 | 127.9 / 134.9 | +17.3 [+9.6, +21.0] |
| Code file, 1st open: colours | 110.0 / 123.1 | 129.2 / 140.8 | +18.4 [+15.0, +22.6] |
| Code file, 2nd open: text | 104.6 / 111.2 | 104.8 / 115.9 | +3.0 [-2.9, +5.2] |
| Code file, 2nd open: colours | 104.6 / 111.2 | 104.8 / 115.9 | +3.1 [-3.0, +5.1] |

Remote on a slow device (`--cpu 4 --net 10,40`), 15 rounds:

| cold | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 1365.7 / 1400.5 | 1170.5 / 1245.2 | -198.7 [-215.1, -165.0] |
| Project chat usable | 2021.3 / 2099.1 | 1839.6 / 1944.1 | -182.4 [-235.4, -145.7] |
| Long tasks over 50 ms | 588.0 / 647.6 | 547.0 / 598.0 | -43.0 [-93.0, -15.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 556.8 / 613.6 | 160.2 / 184.1 | -393.7 [-412.0, -385.6] |
| Code file, 1st open: colours | 557.3 / 613.7 | 821.3 / 837.6 | +259.5 [+245.1, +269.8] |
| Code file, 2nd open: text | 496.9 / 515.2 | 506.4 / 523.2 | +7.5 [-3.3, +26.7] |
| Code file, 2nd open: colours | 496.9 / 515.3 | 506.5 / 523.5 | +7.5 [-3.3, +27.5] |

| warm | base | head | head change |
|---|---:|---:|---:|
| Projects listed | 448.7 / 484.9 | 421.6 / 448.3 | -26.9 [-43.8, -17.2] |
| Project chat usable | 1060.3 / 1134.1 | 1046.9 / 1085.3 | -19.0 [-57.8, +0.2] |
| Long tasks over 50 ms | 465.0 / 515.1 | 450.0 / 488.1 | -23.0 [-50.0, -1.0] |
| Script loaded by then (kB) | 849.9 / 849.9 | 684.2 / 684.2 | -165.7 [-165.7, -165.7] |
| Code file, 1st open: text | 557.9 / 611.1 | 161.5 / 652.3 | -383.8 [-421.5, +61.3] |
| Code file, 1st open: colours | 558.0 / 611.2 | 654.5 / 718.9 | +99.6 [+62.2, +132.6] |
| Code file, 2nd open: text | 499.0 / 539.4 | 509.4 / 584.0 | +9.4 [-2.1, +21.9] |
| Code file, 2nd open: colours | 499.1 / 539.4 | 509.4 / 584.1 | +10.1 [-2.2, +21.8] |

- **Better:** a cold start. The project chat is usable about 15 ms sooner at full speed and 180 ms sooner on
  the slow device.
- **Warm starts:** 6 ms sooner at full speed and nothing reliable on the slow device. Three earlier runs of this
  change showed 12 ms, 5 ms and no reliable gain at full speed, so expect little.
- **Worse:** the colours of the first code file in a session come later, by about 32 ms cold and 18 ms warm at
  full speed, and 260 ms and 100 ms on the slow device. There the text is readable about 390 ms sooner on a cold
  start, and usually on a warm one. At full speed the text isn't reliably sooner on a cold start, and it was 17 ms
  later on a warm one. The second code file was 4 ms slower in the cold full-speed run, and unchanged elsewhere.

Colouring replaces the text on screen, so it keeps what is selected and waits for the end of a drag. The coloured
text must be the plain text exactly, or a selection shifts. NUL characters show as U+FFFD in both, because HTML
would drop them, and `FORCE_BODY` stops DOMPurify from dropping form feeds and line ends at the very start.

Also tried and left out: loading 14 views (Settings, Board, Knowledge and so on) when first opened. It takes
another 187 kB out of the startup script. In 6 rounds, before the benchmark was corrected, it saved roughly
190 ms more on a cold start on the slow device, but nothing clear on a warm one. Each view would then wait for
a download the first time, and couldn't open at all in a Remote page left open while Council updated, since
the old files are gone.

Not changed, but visible in the profile of the same start: formatting reply times (`src/lib/replyTime.ts`, about
20 ms) and following the newest message (`src/lib/follow.ts`, about 16 ms). Both belong to the chat timeline.
