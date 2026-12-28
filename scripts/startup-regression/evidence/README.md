# Results on 2026-12-28, UTC

Base: main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`. All in a Claude cloud container, on the synthetic host, with
`TMPDIR=/run/media/system/NVME2TB/WAR/council-test`.

**Real launcher, window and packaging**

| Tested | Result | File |
|---|---|---|
| T582 `2deb03ce702d2f63bd0d257926226a3023321a1e` with the window program of T585 `b8a926332fa3ee27882915e2b860728371fb528d` | 51 of 51 | [launcher-t582-2deb03c-with-window-t585-b8a9263.md](launcher-t582-2deb03c-with-window-t585-b8a9263.md) |
| That launcher with distrobox 1.7.0's own script | 10 of 10 chosen | [launcher-t582-2deb03c-real-distrobox.md](launcher-t582-2deb03c-real-distrobox.md) |
| T586 `b617f5608f664006ffbd9d8464b540db8aa1a23f`, switched on, with that window and T582 `38bd5bb`, in a throwaway integration | 6 of 6 | [packaging-t586-b617f56-with-t582-38bd5bb-and-t585-b8a9263.md](packaging-t586-b617f56-with-t582-38bd5bb-and-t585-b8a9263.md) |

T582 `38bd5bb`, the commit before, passed the same 51 and 10. The installer and the entry were not run again with `2deb03c`.
An earlier T582 commit, `5fa19af`, ignored `HOME` when `XDG_STATE_HOME` was unset and wrote its log under the account's home
folder. The suite found that, and it was fixed in `6f07951`.

**Stand-in controls.** They show that the suite works, nothing about a launcher.

| Control | Result | File |
|---|---|---|
| The 0.1.69 menu entry | fails 42 of 51 | [control-old-flow.md](control-old-flow.md) |
| The same, with distrobox 1.7.0's own script | fails 5 of 8 chosen, the same five | [control-old-flow-real-distrobox.md](control-old-flow-real-distrobox.md) |
| The reference launcher | passes 51 of 51 | [control-reference.md](control-reference.md) |
| T586 `b617f56` as pushed, switched off | fails 4 of 6, as it should until it is on | [packaging-t586-b617f56-switched-off.md](packaging-t586-b617f56-switched-off.md) |

`test_suite.py` adds the negative controls for single checks: 45 broken launchers, 7 broken installers, 34 ways to a sign-in or
another file outside the fixture, and 11 faults that an earlier version of this suite let pass. For those, see
[gaps-before-and-after.md](gaps-before-and-after.md).

The incident is reproduced on the fixture: with a box that is up but whose log never says `container_setup_done`, the old
entry waits without end and shows nothing, and with one exit code 125 it ends without a word. That shows what the old
flow does then, not why it happened on the computer.

Not tested: how the window looks, a committed integration, and everything in "What it can't show" in
[../README.md](../README.md).
