# Results

## Under load, 2027-01-02, UTC

T840 commit `de6acc096f390e3ddf8b6b5877c391a7524637af`, based on main `72dcb38b641d653723ffca2aad12f15a19a54353`, with 24 busy processes of the
same priority beside the run, on 4 processors: 58 of 58, packaging 7 of 7, with the usual limits
([integrated-t840-under-load.md](integrated-t840-under-load.md)). With 8 busy processes: 58 of 58 too. Here the updater is the stand-in's.
For the real one see [docs/startup-integration.md](../../../docs/startup-integration.md#the-update-with-the-real-updater).

## The integrated launcher, 2027-01-02, UTC

T588 commit `2e7512a2fd6ecef8769e849e11cd365ed63fc0ae`: launcher, window, installer and Council from one tree, based on main `5fbba3c121a9155bea319d1c6fa6c66b795724df`.

| Tested | Result | File |
|---|---|---|
| All scenarios, with the real `install.sh` and Council (debug build) | 58 of 58, packaging 7 of 7 | [integrated-t588.md](integrated-t588.md) |
| With distrobox 1.7.0's own script | 10 of 10 chosen | [integrated-t588-real-distrobox.md](integrated-t588-real-distrobox.md) |
| The 12 scenarios about clicks at once, crashes, killed launchers and the update, three more times | 36 of 36 | |
| The 0.1.69 menu entry, as a control | fails 43 of 51, as before | |

An earlier run on `83700c08` passed 57 of 58. `after_a_crash_left_its_runtime_files` failed on the suite's own check that it ends only
its own processes. A dying process has no environment any more but isn't a zombie yet, so the suite couldn't tell whose it was
(seen in 60 of 60 kills in a test of just that). The suite now waits up to two seconds for such a process to be gone.

The rest of this page is T583's own, about the parts before they were put together.

## The separate parts, 2026-12-31, UTC

Base: main `cac77c0272093d4705de2a189666355755c8e41a`. The launcher, window and packaging branches still start from `afa015e`. All in a Claude cloud container, on the synthetic host, with
`TMPDIR=/run/media/system/NVME2TB/WAR/council-test`.

**Real launcher, window and packaging**

| Tested | Result | File |
|---|---|---|
| T582 `2deb03ce702d2f63bd0d257926226a3023321a1e` with the window program of T585 `b8a926332fa3ee27882915e2b860728371fb528d` | 51 of 51 | [launcher-t582-2deb03c-with-window-t585-b8a9263.md](launcher-t582-2deb03c-with-window-t585-b8a9263.md) |
| That launcher with distrobox 1.7.0's own script | 10 of 10 chosen | [launcher-t582-2deb03c-real-distrobox.md](launcher-t582-2deb03c-real-distrobox.md) |
| T586 `1fe7403b88acaeea9d0bacbf38b6550eacc314d6`, switched on, with those two, in a throwaway integration | 7 of 7 | [packaging-t586-1fe7403-with-t582-2deb03c-and-t585-b8a9263.md](packaging-t586-1fe7403-with-t582-2deb03c-and-t585-b8a9263.md) |

The seven scenarios about crashes, the update and doing without the window were run five more times with that launcher on 2026-12-28: 35 of 35.
The three about a killed launcher or Council were run three more times with the new check of the log folder: 9 of 9.
An earlier T582 commit, `5fa19af`, ignored `HOME` when `XDG_STATE_HOME` was unset and wrote its log under the account's home
folder. The suite found that, and it was fixed in `6f07951`.

**Stand-in controls.** They show that the suite works, nothing about a launcher.

| Control | Result | File |
|---|---|---|
| The 0.1.69 menu entry | fails 43 of 51 | [control-old-flow.md](control-old-flow.md) |
| The same, with distrobox 1.7.0's own script | fails 5 of 8 chosen, the same five | [control-old-flow-real-distrobox.md](control-old-flow-real-distrobox.md) |
| The reference launcher | passes 51 of 51 | [control-reference.md](control-reference.md) |
| T586 `1fe7403` as pushed, switched off | fails 5 of 7, as it should until it is on | [packaging-t586-1fe7403-switched-off.md](packaging-t586-1fe7403-switched-off.md) |

`test_suite.py` adds the negative controls for single checks: 45 broken launchers, 13 broken installers or updates, 34 ways to a sign-in or
another file outside the fixture, and 26 faults that an earlier version of this suite let pass. For those, see
[gaps-before-and-after.md](gaps-before-and-after.md).

The incident is reproduced on the fixture: with a box that is up but whose log never says `container_setup_done`, the old
entry waits without end and shows nothing, and with one exit code 125 it ends without a word. That shows what the old
flow does then, not why it happened on the computer.

Not tested: how the window looks, a committed integration, and everything in "What it can't show" in
[../README.md](../README.md).
