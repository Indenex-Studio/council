# The bounded launcher

`scripts/council-launcher.py` opens the installed Council from the KDE menu on a Bazzite host. It replaces
`distrobox enter <box> -- <council>` as the menu entry's command. It is one file, Python 3.9+ standard
library, and runs on the **host**, not in the box. Council carries it and installs it: [startup-packaging.md](startup-packaging.md).

## Interface

```
council-launcher.py --box NAME --app ABSOLUTE_PATH
```

- `NAME`: letters, digits, `_`, `.`, `-`. `ABSOLUTE_PATH`: only `A-Z a-z 0-9 _ . / @ + : , = -`, because
  `distrobox enter` puts the path in a shell command of its own. There is no way to pass a command or
  further arguments. Council keeps the direct menu entry for anything else (`launcher_takes` in `shortcut/mod.rs`).
- Menu entry: `Exec=/usr/bin/python3 <installed>/council-launcher.py --box claude --app <installed council>`.
- Install both files side by side. Replace them with a rename, never in place.

| Exit code | Meaning |
|---|---|
| 0 | Council answered (the launcher stays until it closes), was already open, or another launcher is opening it |
| 1 | It didn't open, or runs without answering, and the user closed the message. If it runs, only after it ends |
| 2 | Wrong arguments |

**Failure window.** The launcher runs its sibling, with the same Python and no shell:

```
council-startup-dialog.py --diagnostics ABSOLUTE_SANITIZED_LOG_PATH --reason SAFE_CATEGORY
```

Exit 10 means the user chose Retry, 0 that they closed it. Anything else, including a missing file, means
the window couldn't be shown: the launcher then tries `kdialog`, `zenity`, `xmessage` and `notify-send`, and
always writes the same sentence to its own error output. What these windows print is thrown away, because a journal
that takes no more would block them. The start-up lock is free while the window is open, unless
a launch is open that couldn't be noted (see below),
and the window has no time limit, since it waits for a person. So it must exit non-zero by itself when it
can't draw.

**Reasons** (`REASONS` in the launcher is the full list):
`invalid_arguments` `not_on_host` `no_graphical_session` `launcher_stalled` `launcher_error` `state_unwritable`
`account_lookup_failed` `podman_missing` `podman_unresponsive` `podman_error` `distrobox_missing`
`container_missing` `container_paused` `container_removing` `container_transition_timeout`
`container_unhealthy` `container_state_unknown` `container_exited` `container_start_failed`
`container_start_timeout` `storage_mount_failure` `dependency_missing`
`container_init_timeout` `container_user_missing` `app_missing` `app_dependency_missing` `app_check_failed`
`display_unavailable` `app_exited_early` `app_not_ready` `launch_failed` `handoff_timeout`
`handoff_uncertain` `previous_launch_stuck`.
The window needs a general text for a reason it doesn't know.

## The handshake

Council needs no change. A start counts in two steps:

1. **Handed over.** A process of this user runs the app path (`argv[0]`, or the same file) without `mcp`,
   `node` or `shortcut` as its first argument, and is still there 2 seconds later. Those three are Council's helpers.
2. **Opened.** That Council process itself answers on `$XDG_RUNTIME_DIR/council/mcp.sock`: the socket's other end
   (`SO_PEERCRED`) has to be its pid. Council makes the socket after opening its database and creating its window. The
   launcher looks in Council's own view of the files (`/proc/PID/root`), as a box can have its own runtime folder.

Only the second counts as success, for a Council that was already running too. If it isn't seen in time, the
launcher shows `app_not_ready` and leaves Council alone. Retry then waits for that same Council.

The answer shows that Council got through its start and made its window, not that the window is drawn. With the real
app of v0.1.69's code on a virtual display the window was drawn by then on an idle machine, but on a busy one it was
still blank and filled within 3 seconds. Only a signal from Council's own page could show more, and there is none.

The lock on `council.db`, which the packaging notes suggest, isn't used: it comes even earlier (0.36 s against
0.69 s), and another program that has the database open looks the same.

An update that restarts Council counts as opened, although the first copy ends within seconds.

Anyone who changes `mcp::socket_path` or the `mcp`/`node`/`shortcut` arguments in `main.rs` has to change the launcher too.

## What a click does

1. Takes a lock. A second click while one is under way ends with a notification. The system drops the lock
   with the process, so it can't go stale. The lock file, which also holds the note about a launch, is always
   `$XDG_RUNTIME_DIR/council-startup/launcher.lock` (`/run/user/UID/…` when that isn't set). It doesn't depend on where
   the log goes and there is no second choice: if it can't be used, nothing is launched (`state_unwritable`).
2. If Council already runs, in the box or not, leaves it alone and says so.
3. Asks Podman for the box's state. It starts a stopped box with `podman start`, and waits for one that is
   stopping, restarting or being removed. It never stops, removes, creates or unpauses one.
4. Waits until the box is really ready. Two things have to hold:
   - Distrobox finished its setup. The sign is its closing loop (`sleep 15` under the box's main process), or
     for a box with its own init, `systemctl is-system-running`. Nothing else counts, however long the box has
     been up, and its log is never read.
   - As this user, in the box: the user id matches, the app is executable, `ldd` works and finds its libraries, and
     the Wayland socket is there (not required when `DISPLAY` is set). A check that can't be made has failed.
   A box whose health check says `starting` or `unhealthy` is waited for, and never used.
5. Looks once more that the box is the same running, healthy one, then runs `distrobox enter`, which passes on the
   desktop's environment as before. Then the handshake above.

| Limit | Seconds |
|---|---|
| From the click until the box is ready | 120 |
| Looking up the user's account, within the limit above | 5 |
| `podman start` / any other Podman question | 45 / 10, never past the limit above |
| Until Council's process is there / answers | 30 / 45 |
| Starting any program for this, `distrobox enter` included | not after the 120 above |
| The whole start, checked from another thread | about 5 minutes |

Waiting between looks grows from 0.25 to 3 seconds. `podman start` runs again only after one failure, up to
three times in all: "creating temporary passwd file" with `…/overlay/…/merged/etc/passwd: no such file or
directory`. Every other failure ends the attempt, exit code 125 included. Neither count starts again when the box's
state changes in between. A `podman start` that ran out of time isn't repeated either, because it may still work.
After that, only the user's Retry or a new click tries again.

## A launch that doesn't come to an end

Every launch puts a random mark in the environment, which `distrobox enter` passes into the box. While it launches,
the launcher also adopts whatever loses its parent (Linux's "child subreaper"). So it finds everything that carries
the mark or descends from the launch, whatever it is called and even without its environment. The lock file notes
these processes by pid and start time, for a later launcher, and for Retry, which reads it anew because another click
may have launched meanwhile.

- While no Council process exists, everything of it on the host is ended, also what outlives its parent. The same
  happens when the launcher itself is ended during the start, as at logout.
- A process that is already in the box, or that left the helper's process group, isn't ended, as it may become Council
  at any moment. The reason is then `handoff_uncertain`, and neither Retry nor a new click launches again while it is
  there. They wait for it, and use the Council it brings.
- If the helper ends with code 0 and Council never showed, the launcher still waits for the full time limit.

**When the note can't be written**, as on a full disk:

- A launch is noted before it begins. If that fails, nothing is launched: `state_unwritable`.
- If a later note fails, the file is cut back to that first one, which needs no room. The launcher then keeps the
  lock through Retry, and after its window is closed, until the launch is over, Council is there, or the note can
  be written. Other clicks meanwhile only say that an earlier attempt hasn't come to an end.
- If such a launcher is ended, the next one finds only that a launch began. It never launches on that, even when it
  sees nothing of it: `handoff_uncertain`, until Council shows up or the computer is restarted.
- Once Council was seen there is nothing left to protect, and the note is cleared if it can't be updated.

**The account.** Its name and home can come from a server, so the lookup runs in a thread with its own limit. Too slow
and unknown are both `account_lookup_failed`. A Council that is already open is found without it.

After Council opened, the launcher looks once a second whether it is still there. A helper that outlives it by 10
seconds is ended. If the launcher was killed meanwhile, the next one does that. What Council itself leaves running, such
as a worker's CLI, is never ended and doesn't stop a new launch.

## The log

`$XDG_STATE_HOME/council/startup/`, or `$HOME/.local/state/council/startup/` when that isn't set. The account's
own home folder is used only when `HOME` isn't an existing absolute folder, and
`$XDG_RUNTIME_DIR/council-startup/` when the chosen one can't be written. Folder 0700, files 0600.

One JSON-lines file per launch, 256 KiB at most. The newest ten are kept, and any whose launcher still runs, as its
failure window may be showing it. A line holds the time, elapsed milliseconds, the step, and fixed words and
numbers: state, health, attempt, exit code, reason. Text that a program printed never gets in, nor do names or
paths. A thread of its own writes it, so a disk that doesn't answer delays neither the start nor the message.

While it waits, the launcher asks the same things again every few seconds. Only the first answer gets a line. The same answer again
is counted, and the count is written as `"repeated": N` every 30 seconds, when the answer changes, and before any other
step. So a different answer shows at once, and every step of the start (`begin`, `start`, `start_failed`, `launch`, `result`
and so on) always has its own line. A wait of 120 seconds takes 13 lines, where it took about 100.

## What it can't do

- It is tested against stand-ins only. No real Podman box, KDE session or journal was used, and neither the
  overlay error nor the suppressed journal is proven to be the cause of what was seen on the computer.
- The closing loop was read in Distrobox 1.7.0's script. A version that ends its setup in another way would be refused
  with `container_init_timeout` every time, so check the installed one before switching the menu entry.
- So would a Distrobox that waits for its log line even when the box **already runs** (`handoff_timeout`). Versions
  1.8.1.2 and 1.8.2.5 don't, according to T584's findings.
- A launch that hands Council to a service outside its own process tree, and drops the environment too, can't be
  followed. In a box made with unshared groups the mark can't be read, so there only descent counts, which a killed
  launcher can't note any more. Council's own database lock still keeps two from running on the same data.
- The uncertain state above can outlast a launch that did end, if the disk was full and the launcher was killed. Only
  opening Council another way or restarting the computer clears it.
- On a file system that turned read-only during a launch, the file can't be cut back either. If the launcher is then
  ended too, the next one relies on the last note that was written.
- The lock file goes with the runtime folder at the end of the last login session, or if someone deletes it. A launch
  still under way then is unknown to the next one.
- A launcher frozen in the system itself keeps the lock, so further clicks only say that Council is opening.
- The failure window has no time limit. If it hangs without showing, only the log tells.

Found in review and still open, as they touch neither a second launch nor the time limits:

- A Council that replaces another within the 2 seconds after its answer is reported as already open without being asked
  itself.
- `distrobox enter` goes by the desktop's `USER`, the checks before it by the account database. If the two differ, the
  checks were made for another name.
- After Council closed, only the first helper process is watched. Something that this one left on the host can stay.

Tests: `python3 -B -m unittest test_council_launcher` in `scripts/proof_tests`, part of the proof's script tests. They
have to pass on Python 3.12 too: a signal during `Thread.join` behaves differently there.
