# Results on 2026-12-27, UTC

Base: main `afa015e47d5ddbfa2a7ae506106873cc41c8487a`. All in a Claude cloud container, on the synthetic host.

**Real launchers and packaging**

| Tested | Result | File |
|---|---|---|
| T582 `6f07951049acadfc40cdeae906a98767a5efc32b` | 45 of 45 | [launcher-t582-6f07951.md](launcher-t582-6f07951.md) |
| The same, with distrobox 1.7.0's own script | 10 of 10 chosen | [launcher-t582-6f07951-real-distrobox.md](launcher-t582-6f07951-real-distrobox.md) |
| T586 `16a8fce5c533a284077b5d714d9bac81c35b8625`, switched on, with that launcher, in a throwaway integration | 4 of 4 | [packaging-t586-16a8fce-with-t582-6f07951.md](packaging-t586-16a8fce-with-t582-6f07951.md) |

One finding on the way: T582 `5fa19af` ignored `HOME` when `XDG_STATE_HOME` was unset and wrote its log under the account's
home folder (44 of 45). `6f07951` passes that scenario. In the first run of `5fa19af`, three more scenarios failed because of
this suite (it asked for Podman's own words in the log, took Council's output for the launcher's, and gave
`/etc/passwd.done` a time in the future). They were corrected before the run that counts.

**Stand-in controls.** They show that the suite works, nothing about a launcher.

| Control | Result | File |
|---|---|---|
| The 0.1.69 menu entry | fails 36 of 45 | [control-old-flow.md](control-old-flow.md) |
| The same, with distrobox 1.7.0's own script | fails 5 of 8 chosen, the same five | [control-old-flow-real-distrobox.md](control-old-flow-real-distrobox.md) |
| The reference launcher | passes 45 of 45 | [control-reference.md](control-reference.md) |
| T586 `16a8fce` as pushed, switched off | fails 3 of 4, as it should until it is on | [packaging-t586-16a8fce-switched-off.md](packaging-t586-16a8fce-switched-off.md) |

The incident is reproduced on the fixture: with a box that is up but whose log never says `container_setup_done`, the old
entry waits without end and shows nothing, and with one exit code 125 it ends without a word. That shows what the old
flow does then, not why it happened on the computer.

Not tested: the real failure window (T582's sibling), a committed integration, and everything in "What it can't show"
in [../README.md](../README.md).
