# Does Council start on Bazzite?

A black-box check of `scripts/council-launcher.py` (docs/startup-launcher.md) and of the menu entry that
installs it. The launcher runs as a real program on a synthetic host: its own home folder, `PATH`, container,
dialog and Council. No real container, journal, desktop, account or provider is involved, and it only runs
in a cloud container.

```bash
python3 scripts/startup-regression/run.py --rev COMMIT              # a launcher, about 5 minutes
python3 scripts/startup-regression/run.py --rev COMMIT --council FILE   # and installing, with Council built from it
python3 scripts/startup-regression/run.py --rev COMMIT --dialog FILE    # with the real failure window program
python3 scripts/startup-regression/run.py --control old --open 12 --fail 25   # what 0.1.69 does, for comparison
cd scripts/startup-regression && python3 -B -m unittest -v          # does the suite itself work? about 3 minutes
```

Exit code 0: all passed. 1: a scenario failed. 2: not known: nothing to test, not a cloud container, or the
launcher asked the fixture something that it can't answer (`UNKNOWN`). That is never a pass, and no finding against
the launcher. `--report` writes a table, which says whether a real launcher or a stand-in control was tested.

## What is real and what isn't

| Part | Here |
|---|---|
| Launcher, `install.sh`, Council's `shortcut` command | The real ones, from the commit |
| Podman, desktop tools, `gh` | `fakes/fake.py`. Anything that would stop, remove, create, reset or prune is refused and fails the run |
| Distrobox | A copy of what `distrobox enter` 1.7.0 asks Podman. `--real-distrobox FOLDER` uses a distribution's own scripts instead, on the same fake Podman |
| The box | A real process that ends its setup in a real `sleep 15` loop, because launchers look at `/proc` |
| Council | `fakes/app.c`, a real program at the installed path, with its lock, socket and `mcp` helpers. Its self-update only swaps the file: the real updater runs in `scripts/startup-packaging-check.py`, also with the real launcher |
| The failure window | A stand-in that keeps what it was given and answers as the scenario says. With `--dialog FILE`, or when the commit has one, the real program, on a stand-in for KDialog that opens its diagnostics and then presses Retry or Close |

`guard/sitecustomize.py` is loaded into the launcher. It refuses, and reports, every program outside the
fixture, even by absolute path or through a link, and shells, network connections, signals to processes that aren't the
launcher's, and writes outside the fixture. It sees Python only, so what a program
started by the launcher does isn't checked, but only stand-ins can be started. Every thread is watched, and a Python that
the launcher starts has to run a program of the fixture's with the guard on. `shutil.which` finds none of this machine's
programs, so a real Podman or KDE tool here changes nothing.

Reads are judged before the file is opened. A sign-in (`.claude`, `.codex`, `gh`, `.ssh` and the like) is refused wherever it is
and by whatever name: a link, a folder handle, `/proc`, a second name. The fixture's own are made up. Of this machine only its
system folders can be read, and the environment or memory of a process only when the harness started it. The harness holds itself to
the same: it finds its processes below itself, never by looking into others, and follows no link in the made-up home folder. Shell
scripts and Council itself aren't watched. They get an environment without this machine's variables, and a made-up `HOME`.

`install.sh` and a distribution's Distrobox scripts need a few real programs such as `sed` and `mkdir`. Those are in a
folder of their own that is only on the script's `PATH`, and `rm` there is a stand-in that stays inside the fixture.

The stand-ins start programs from argument lists only. Distrobox passes its command on as `sh -c TEXT`. The fake Podman
splits plain words out of that text and refuses, and reports, anything that a shell would interpret. The one shell
text that does run is inside a distribution's own scripts, with `--real-distrobox`, and `install.sh`.

Scenarios put their files in `TMPDIR`, any folder whose path has at most 73 bytes, since Council's socket has to fit.
The project's scratch folder, `/run/media/system/NVME2TB/WAR/council-test`, does. A longer one ends with exit code 2.
At the end only processes that carry the fixture's random token in their environment are ended.

Packaging scenarios run the menu entry only when it is exactly the agreed one and the installed Council, launcher
and dialog are the files under test. Only then does the stand-in Council take the real one's place. The release is signed
with a key made for the run, and `install.sh` runs as a copy that trusts it. The 0.1.69 that gets replaced, also while it is
open, is the stand-in too. The last line says how many packaging scenarios ran.

## What every scenario checks

At most one live Council, and nobody ends it. Workers and `council mcp` helpers keep running. Council opens
only after the box's setup, in the box, with its display. The launcher ends when Council does and leaves no process
or temporary file, and no launch that only waited its turn opens Council again once it closes. The home folder is byte for byte the same outside the log folder. The dialog gets exactly the two
agreed arguments, and the log has no secrets or terminal codes. Nothing destructive is called.

Each try has its own limit, which begins with the launch or the user's Retry: Council open within 30 seconds plus the box's
own setup time, and the user told within 150, 30 more than the launcher's documented 120. The time that the user takes to
answer counts for neither. One passing exit code 125 has to be got over without asking.

A failure has to name its own cause, in four places: the category that the window gets, the log, the message of a real window
program (or the desktop message), and at least two filled rows of its diagnostics. The heading and sentences that fit any failure
don't count. What each cause has to say is the table at the top of `scenarios.py`.

When nothing failed, nobody may be told so. That is checked in every scenario that doesn't expect a failure. A failure that
several clicks share gets one window, also after the user closed it. Without a window program, the message has to lead to a log that the
user can read, that names the cause and holds no secrets.

Council gets no arguments. After it closed, the runtime folder holds its own socket and at most one lock, and the log folder
only finished logs: `NAME.log`, whole to the last line, and its rotations `NAME.log.1`, `.2` and so on without a gap. Anything
else there fails the run, whatever its name, also when a launcher that was killed during setup left it.

After a crash, a scenario launches again only when every process of the last launch is gone and its socket is dead, and gives
that thirty seconds. After an update the menu entry is written anew and launched, first beside the open Council, then after it
closed.

A desktop message counts only when a person would have seen it: a call that shows a text about Council, with a display,
from a tool that could draw. A menu entry counts only when KDE lists it.

## The controls

`controls/old_flow.py` is the 0.1.69 menu entry and has to fail. `controls/reference.py` is the smallest launcher that
passes, so no scenario asks the impossible. `controls/window.py` is the same for the failure window. `test_suite.py` breaks it in 45 ways, and the check that is
meant for each has to notice. It also tests the harness: refused commands, whose processes are ended, scratch folders,
sign-ins, and what may be run after installing. `controls/install.sh` is the smallest installer that passes, and
`controls/council.py` the smallest `council shortcut`. Together they are broken in 13 ways.

## What it can't show

- Real hardware: Bazzite, KDE, SELinux, rootless Podman, overlay storage, a real reboot or journald's own
  rate limit. Exit code 125 and the missing `container_setup_done` are played back, their cause isn't known.
- Which distrobox the computer has. 1.7.0 is what Ubuntu 24.04 packages.
- A process that the kernel can't end (a frozen disk). "Hangs" here still die to SIGKILL.
- How anything looks, and that the real app writes its menu entry by itself when it first opens
  after an update. Here `council shortcut` of the same commit writes it (`scripts/startup-packaging-check.py` is for that).
- A box with its own init system, a rootful box, or a second user.

Results: [evidence/](evidence/). Real launchers and stand-in controls have separate files.
