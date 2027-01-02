# Council startup recovery on KDE

The host launcher runs its sibling with Python 3.9 or newer and an argument list.

```
council-startup-dialog.py --diagnostics ABSOLUTE_SANITIZED_LOG_PATH --reason SAFE_CATEGORY
```

The window has no dependency on the Council process. **Retry** returns 10 to the launcher.
**Close**, Escape and the window close button return 0. **Startup Diagnostics** switches
between recovery and the current attempt's details. The disclosure arrow changes direction
so that the width of the middle action stays the same. Each page is a native KDialog
invocation. The window manager controls placement and the theme supplies button icons.

KDialog's exit code 1 can also mean it failed to parse its arguments. The dialog waits up
to ten seconds for `--print-winid` to confirm it showed a window before accepting any choice.
Once visible, the window waits for the person. If it cannot be shown, a critical
`notify-send` notification gives a next step. Successful delivery returns 0, never Retry.
If neither tool works, exit 1 lets the launcher try its remaining fallbacks. Bad arguments
return 2. No package installation is requested.

## Diagnostics

The launcher contract checked here is `6717e30216b505ee8e1712cb51a920226ba2d8c0`.
The dialog recognizes its 33 categories and has generic copy for future ones. It reads
only on request, with a two-second limit. It accepts private, singly linked, regular
`startup-YYYYMMDDTHHMMSS-ffffff-PID.log` files in the user's private `council/startup`
directory under absolute `XDG_STATE_HOME` or the default `~/.local/state`. Other locations,
including a runtime-directory fallback, show the unavailable view. It follows no user
symlinks. The standard Bazzite system alias from `/home` to `/var/home` is recognized.

Each launcher's JSON-lines file can contain multiple retries. Only the latest completed
failure matching the requested category and attempt supplies details. The view formats
fixed phrases and bounded numbers. No file path, free-form log text, command, clipboard
action or external viewer is passed to KDialog or the notification server.

The temporary file category groups passwd and group file errors. Exit 125 alone does
not identify either. The launcher checks container readiness directly, so a timeout does
not identify a missing log marker, journal suppression or an overlay fault.

## Regression evidence

```
python3 -B -m unittest discover -v -s scripts/proof_tests -p 'test_startup*.py'
```

The 20 tests use private fixture folders and stand-in executables. They cover button
results, invalid arguments, failure before the window appears, notification failure,
stale attempts, links, permissions, malformed files, size limits and untrusted content.
The project proof discovers them with the other script tests.

The [final captures](../.council/visuals/startup-recovery/final/) used synthetic reports
on an isolated Xvfb display with KDialog 25.04.0, Qt 6.8 and Breeze at 2× scale. Opening
and closing details then selecting Retry returned 10. Closing the timeout details and
pressing Escape on unavailable details both returned 0. The 1114 × 384 client areas
kept pixel-identical Retry and Close controls across views. Capture 06 used the actual
`notify-send` command with a private D-Bus session and Dunst standing in for Plasma's
notification server. Notification styling depends on the host.

No live Bazzite desktop, Wayland compositor, Podman, Distrobox, journal, account or
provider was used. Packaging and the launcher are separate changes.
