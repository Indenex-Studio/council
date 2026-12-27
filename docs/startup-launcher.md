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

If only the first is seen in time, the launcher says so in a notification and leaves Council alone. Anyone
who changes `mcp::socket_path` or the `mcp`/`node` arguments in `main.rs` has to change the launcher too.
