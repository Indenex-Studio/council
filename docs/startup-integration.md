# The startup launcher, put together

What went into one tree, what had to be settled, how it was checked, and what is still open.

**State:** in the code, not released. The first release with the launcher is **pending** until one is published. Before that it
needs two independent reviews, the user's approval, and the user's sign-off on how the window looks.

## The parts

Each was taken in by a merge of exactly this commit. The coordinator confirmed the pins.

| Part | Commit | Its own independent review |
|---|---|---|
| T582, the launcher | `2deb03ce702d2f63bd0d257926226a3023321a1e` | Passed (T711) |
| T583, the start-up regression suite | `ad85618601a8e5cab15f814d893cc5f700bd5ec5` | **None that passed.** T825 found nothing to change, but ended as blocked, as `main` had moved and its proof couldn't run. The proof and reviews of this tree have to cover it |
| T584, what is known about the cause | `68f5de58989ce131e0e2c4f1b426e34fe6a073af` | Passed (T739) |
| T585, the failure window | `b8a926332fa3ee27882915e2b860728371fb528d` | Passed (T659), which didn't judge its look. **There is no record that the user approved the look** |
| T586, installer and menu entry | `1fe7403b88acaeea9d0bacbf38b6550eacc314d6` | Passed (T735) |

`scripts/council-startup-dialog.py` is byte for byte the one of T585.

## What had to be settled

- **One merge conflict**, in `src-tauri/src/lib.rs`: `main` had added the module `settings_patch` where T586 added `shortcut`. Both stay.
  `README.md` and `docs/project-notes.md` merged by themselves and keep what `main` says.
  `main` `c43f19d4` (0.14.3) came in last, without a conflict. It changes the front end and the version, nothing that takes part in the start.
- **The switch** in `shortcut/mod.rs` is on.
- **Paths.** The packaging quoted any path for the launcher, but the launcher refuses a space and other characters that
  a shell would read. Such an entry would only ever have shown an error. It now keeps the direct command. A Rust test asks the real launcher, so that the
  two rules can't drift apart.
- **`council shortcut`** was new to the launcher, which took it for an open Council.
- **Repeated log lines** are limited in both programs, with counts: [the launcher's log](startup-launcher.md#the-log), and
  `src-tauri/src/repeats.rs` for Council's own. New reasons are written at once. Starts, stops, recoveries and failures to save are never held back.
  journald and other programs aren't touched.
- **The regression suite** could take a dying process of its own for somebody else's ([evidence](../scripts/startup-regression/evidence/README.md)).

## Checked

In a cloud container, on made-up home folders, with stand-ins for Podman, `gh` and the provider CLIs.

| What | Result |
|---|---|
| [Start-up scenarios](../scripts/startup-regression/evidence/README.md) with the real launcher, window program, `install.sh` and Council, among them six clicks at once, exit code 125, and a setup line that never comes | 58 of 58 |
| The suite's own tests, which break a launcher and an installer on purpose | 24 of 24 |
| The same scenarios with 24 busy processes beside them on 4 processors | 58 of 58 |
| `scripts/startup-packaging-check.py`: the real updater takes the last `main` without the launcher to this version, see below | Passed |
| The window in KDialog 23.08 on a private virtual display, started by the launcher: Retry from the details tries again, Close and Escape end it, without KDialog a notification appears | As described |
| A box that is never ready | Window after 121 seconds, 13 log lines |

Screenshots of the integrated window, with made-up failures:
[start failure](../.council/visuals/startup-integrated/01-container-start.png),
[its details](../.council/visuals/startup-integrated/02-start-diagnostics.png),
[timeout](../.council/visuals/startup-integrated/03-setup-timeout.png),
[its details](../.council/visuals/startup-integrated/04-timeout-diagnostics.png),
[no details](../.council/visuals/startup-integrated/05-diagnostics-unavailable.png),
[notification](../.council/visuals/startup-integrated/06-notification.png).
Icons and colours come from the computer's theme. The warning sign differs from T585's own captures, which used a newer Breeze.
The notification was drawn by Dunst, not by Plasma.

The full proof's report is in the last commit message of the branch and belongs in the pull request.

### The update, with the real updater

`scripts/startup-packaging-check.py` builds `main` `72dcb38b` (0.15.1, the last one without the launcher) and this code as 0.16.0. The
first one is installed with the menu entry of v0.1.69, automatic updates on, as they come. What happens then is its own doing:

| The release on offer | What 0.15.1's updater does |
|---|---|
| Its own version | Asks for it, downloads nothing |
| 0.16.0, signed with another key | Downloads all of it and refuses: "The signature was created with a different key than the one provided". Stays open. Program and menu entry are as they were |
| 0.16.0, altered after signing | The same, with "The signature verification failed" |
| 0.16.0, signed with the right key | Puts it in place, quits with code 0 and starts it. 0.16.0 takes over the same database, finds nothing newer, writes both scripts and moves the menu entry to the launcher |
| The same, while the real launcher has 0.15.1 open | It updates, quits and starts 0.16.0 in the same way. The launcher ends with code 0, shows nothing and stops nothing. Distrobox and Podman are stand-ins, and this home folder has no menu entry |

The release is on this machine, over https and with GitHub's redirects. Its key is made for the run. The project's key is never used, and
the two builds know neither it nor the real address. Only the exported copies are changed: the key and the address in `tauri.conf.json`, and
the version number of the newer one. `test_startup_packaging_check.py` holds what ships to the one key and the one address.

It doesn't show a release build (these are debug builds, without the release's optimization and stripping), the files that
GitHub's release workflow makes and signs, GitHub's own servers, an installed copy of an older published version such as v0.1.69, or
**Restart now** and the check every six hours, which call the same functions. The update that the app makes at its launch is the one that ran.

## Not shown, and only a real computer can

On Bazzite with KDE, before or right after the first release:

1. Opening from the menu with the box running, with it stopped, and right after a restart of the computer.
2. That the installed Distrobox ends its setup in the `sleep 15` loop that the launcher looks for. If it doesn't, every cold start ends in
   the timeout window. **Open without startup checks** in the entry's right-click menu still starts Council then.
3. The window and the notification in Plasma on Wayland, in the user's theme and scale.
4. The update from the installed version through a release that GitHub built, signed and published, and that the menu entry moves
   after it. Here it ran only against a made-up release, from `main` at 0.15.1.
5. SELinux, rootless Podman with overlay storage, and journald's own rate limit.

The cause of the failure isn't proven, neither the overlay nor the suppressed journal ([bazzite-startup.md](bazzite-startup.md)). The launcher
depends on neither.

## Known and left alone

- The window has no text of its own for `account_lookup_failed`, which the launcher got after T585 was pinned, and shows its general one.
  For `state_unwritable` it names the state folder, while the launcher means the runtime folder. Both are texts in the window.
- For wrong arguments the window offers Retry, which does nothing. Council writes no entry that leads there.
- The open points at the end of [startup-launcher.md](startup-launcher.md).
