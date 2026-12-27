# The bounded launcher

`scripts/council-launcher.py` opens the installed Council from the KDE menu on a Bazzite host. It replaces
`distrobox enter <box> -- <council>` as the menu entry's command. It is one file, Python 3.9+ standard
library, and runs on the **host**, not in the box. Nothing installs it yet: that is the integrator's step.

## Interface

```
council-launcher.py --box NAME --app ABSOLUTE_PATH
```

- `NAME`: letters, digits, `_`, `.`, `-`. `ABSOLUTE_PATH`: only `A-Z a-z 0-9 _ . / @ + : , = -`, because
  `distrobox enter` puts the path in a shell command of its own. There is no way to pass a command or
  further arguments.
- Menu entry: `Exec=/usr/bin/python3 <installed>/council-launcher.py --box claude --app <installed council>`.
- Install both files side by side. Replace them with a rename, never in place.

| Exit code | Meaning |
|---|---|
| 0 | Council opened (the launcher stays until it closes), or was already open or opening |
| 1 | It didn't open and the user closed the message |
| 2 | Wrong arguments |

**Failure window.** The launcher runs its sibling, with the same Python and no shell:

```
council-startup-dialog.py --diagnostics ABSOLUTE_SANITIZED_LOG_PATH --reason SAFE_CATEGORY
```

Exit 10 means the user chose Retry, 0 that they closed it. Anything else, including a missing file, means
the window couldn't be shown: the launcher then tries `kdialog`, `zenity`, `xmessage` and `notify-send`, and
always writes the same sentence to its own error output. The start-up lock is free while the window is open,
and the window has no time limit, since it waits for a person. So it must exit non-zero by itself when it
can't draw.

**Reasons** (`REASONS` in the launcher is the full list):
`invalid_arguments` `not_on_host` `no_graphical_session` `launcher_stalled` `launcher_error` `state_unwritable`
`podman_missing` `podman_unresponsive` `podman_error` `distrobox_missing`
`container_missing` `container_paused` `container_removing` `container_transition_timeout`
`container_unhealthy` `container_state_unknown` `container_exited` `container_start_failed`
`container_start_timeout` `storage_mount_failure` `dependency_missing`
`container_init_timeout` `container_user_missing` `app_missing` `app_dependency_missing` `app_check_failed`
`display_unavailable` `app_exited_early` `launch_failed` `handoff_timeout` `previous_launch_stuck`.
The window needs a general text for a reason it doesn't know.

## The handshake

Council needs no change. A start counts in two steps:

1. **Handed over.** A process of this user runs the app path (`argv[0]`, or the same file) without `mcp` or
   `node` as its first argument, and is still there 2 seconds later. Those two are Council's helpers.
2. **Opened.** `$XDG_RUNTIME_DIR/council/mcp.sock` was made after this launch and accepts a connection. Council
   makes it after opening its database and creating its window.

The lock on `council.db`, which the packaging notes suggest, isn't used: it comes before the window, and another
program that has the database open looks the same. With the real app of v0.1.69's code on a virtual display the
lock was there after 0.36 s and the socket after 0.69 s, and the window was fully drawn when the launcher called
it open. A Retry needs no look at the lock either, because it first looks for Council's process. For the same
reason an update that restarts Council counts as opened, although the first copy ends within seconds. A box with
its own init has its own runtime folder, so there only the first step counts.

If only the first is seen in time, the launcher says so in a notification and leaves Council alone. Anyone
who changes `mcp::socket_path` or the `mcp`/`node` arguments in `main.rs` has to change the launcher too.

## What a click does

1. Takes a lock. A second click while one is under way ends with a notification. The system drops the lock
   with the process, so it can't go stale.
2. If Council already runs, in the box or not, leaves it alone and says so.
3. Asks Podman for the box's state. It starts a stopped box with `podman start`, and waits for one that is
   stopping, restarting or being removed. It never stops, removes, creates or unpauses one.
4. Waits until the box is really ready. Two things have to hold:
   - Distrobox finished its setup. The sign is its closing loop (`sleep 15` under the box's main process), or
     for a box with its own init, `systemctl is-system-running`. Failing those, a box up for a minute with
     `/etc/passwd.done` written since its start, or up for ten minutes. The box's log is never read.
   - As this user, in the box: the user id matches, the app is executable, `ldd` finds its libraries, and the
     Wayland socket is there (not required when `DISPLAY` is set).
5. Looks once more that the box is the same running one, then runs `distrobox enter`, which passes on the
   desktop's environment as before. Then the handshake above.

| Limit | Seconds |
|---|---|
| From the click until the box is ready | 120 |
| `podman start` / any other Podman question | 45 / 10, never past the limit above |
| Until Council's process is there / answers | 30 / 45 |
| The whole start, checked from another thread | about 4 minutes |

Waiting between looks grows from 0.25 to 3 seconds. `podman start` runs again only after one failure, up to
three times in all: "creating temporary passwd file" with `…/overlay/…/merged/etc/passwd: no such file or
directory`. Every other failure ends the attempt, exit code 125 included. A `podman start` that ran out of time
isn't repeated either, because it may still work. After that, only the user's Retry or a new click tries again.

A launch that ran out of time is ended only while no Council process exists. Its process is noted in the lock
file by pid, start time and boot, so if the launcher is killed, the next one waits for that launch instead of
starting a second.

## The log

`$XDG_STATE_HOME/council/startup/`, or `$HOME/.local/state/council/startup/` when that isn't set. The account's
own home folder is used only when `HOME` isn't an existing absolute folder, and
`$XDG_RUNTIME_DIR/council-startup/` when the chosen one can't be written. Folder 0700, files 0600. One JSON-lines file per launch, 256 KiB at most, the
newest ten are kept. A line holds the time, elapsed milliseconds, the step, and fixed words and numbers:
state, health, attempt, exit code, reason. Text that a program printed never gets in, nor do names or paths.

## What it can't do

- It is tested against stand-ins only. No real Podman box, KDE session or journal was used, and neither the
  overlay error nor the suppressed journal is proven to be the cause of what was seen on the computer.
- A Distrobox that also waits for its log line when the box **already runs** (proposed upstream in
  [#2307](https://github.com/89luca89/distrobox/pull/2307)) could wait forever again. The launcher then ends it
  after 30 seconds and says so, but Retry won't help. Check the installed version before switching the menu entry.
- When Council runs but never answers, the user gets a notification and the launcher touches nothing.
- Something started past all limits (a frozen disk, say) can still come up later. A new click finds it, and
  Council's own database lock keeps two from running on the same data.
- A launcher frozen in the system itself keeps the lock, so further clicks only say that Council is opening.
- The failure window has no time limit. If it hangs without showing, only the log tells.

Tests: `python3 -B -m unittest test_council_launcher` in `scripts/proof_tests`, part of the proof's script tests.
