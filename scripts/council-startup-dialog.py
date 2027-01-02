#!/usr/bin/env python3
"""Council's host-side failure window. Only the launcher can retry a launch."""

import html
import json
import os
import re
import select
import stat
import subprocess
import sys
import textwrap
import threading


RETRY = 10
UNAVAILABLE = 1  # Let the launcher try its other host tools.
SHOW_TIMEOUT = 10
MAX_REPORT = 256 * 1024 + 4096  # The launcher still appends the final result at its limit.

WAIT = "Wait a few seconds, then choose Retry."
LATE = "If Council hasn’t opened, choose Retry."
CHECK = "Check the container setup before retrying."
INSTALL = "Check the Council installation before retrying."
RECHECK = "Choose Retry to check the same instance again."
GENERIC = ("Startup failed", "The launcher couldn’t confirm that Council opened.", LATE)

# Only these sentences, checked numbers and the fixed labels below reach the UI.
# The short description is also the result shown in Startup Diagnostics.
MESSAGES = {
    "invalid_arguments": ("Invalid shortcut", "The Council shortcut has invalid arguments.", INSTALL),
    "not_on_host": ("Wrong environment", "The launcher is running inside a container.",
                    "Open Council from the desktop application menu."),
    "no_graphical_session": ("No graphical session", "The launcher couldn’t find a desktop session.",
                             "Open Council from your desktop session."),
    "launcher_stalled": ("Launcher stalled", "The launcher stopped responding during startup.", LATE),
    "launcher_error": ("Launcher error", "The launcher encountered an unexpected error.", WAIT),
    "state_unwritable": ("State folder unavailable", "The launcher couldn’t write to its state folder.",
                         "Check free space and folder permissions."),
    "podman_missing": ("Podman unavailable", "The launcher couldn’t find Podman on this computer.", CHECK),
    "podman_unresponsive": ("Podman timeout", "Podman didn’t answer in time.", WAIT),
    "podman_error": ("Podman error", "Podman couldn’t confirm the container’s state.", WAIT),
    "distrobox_missing": ("Distrobox unavailable", "The launcher couldn’t find Distrobox on this computer.", CHECK),
    "container_missing": ("Container missing", "Podman couldn’t find Council’s container.", CHECK),
    "container_paused": ("Container paused", "Council’s container is paused.", CHECK),
    "container_removing": ("Removal in progress", "Podman reports that the container is being removed.", CHECK),
    "container_transition_timeout": ("Transition timeout", "The container didn’t finish changing state in time.", WAIT),
    "container_unhealthy": ("Unhealthy container", "The container didn’t pass its health check.", CHECK),
    "container_state_unknown": ("Unknown container state", "The launcher couldn’t verify the container’s state.", WAIT),
    "container_exited": ("Container exited", "Council’s container stopped just after it started.", CHECK),
    "container_start_failed": ("Container start failed", "Podman couldn’t start Council’s container.", WAIT),
    "container_start_timeout": ("Container start timeout", "Podman didn’t confirm the container started in time.", WAIT),
    "storage_mount_failure": ("Temporary file error",
                              "Podman couldn’t create a temporary file needed to start the container.", WAIT),
    "dependency_missing": ("Missing dependency", "Podman couldn’t find a file needed to start the container.", CHECK),
    "container_init_timeout": ("Readiness timeout",
                               "The launcher couldn’t confirm that the container was ready in time.", LATE),
    "container_user_missing": ("User check failed", "The container couldn’t confirm your user account.", CHECK),
    "app_missing": ("Program unavailable", "Council is missing or can’t run inside the container.", INSTALL),
    "app_dependency_missing": ("Missing library", "A library Council needs is missing in the container.", INSTALL),
    "app_check_failed": ("Program check failed", "The launcher couldn’t check Council inside the container.", INSTALL),
    "display_unavailable": ("Display unavailable", "The container couldn’t reach your desktop session.",
                            "Check the desktop session before retrying."),
    "app_exited_early": ("Early exit", "Council closed before its window was ready.", WAIT),
    "app_not_ready": ("Window not ready", "Council is running, but its window hasn’t answered.", RECHECK),
    "launch_failed": ("Launch failed", "Council didn’t start in its container or closed immediately.", WAIT),
    "handoff_timeout": ("Launch timeout", "Council didn’t start within the time limit.", LATE),
    "handoff_uncertain": ("Launch still pending", "The launch may still finish and open Council.", LATE),
    "previous_launch_stuck": ("Earlier launch stalled", "An earlier attempt to open Council stalled.", WAIT),
}


def private_log(path):
    """Open only an owned, private launcher log. Pin each directory as we go."""
    state = os.environ.get("XDG_STATE_HOME", "")
    if not os.path.isabs(state):
        state = os.path.join(os.environ.get("HOME", ""), ".local", "state")
    folder, name = os.path.split(path)
    if (not os.path.isabs(state) or folder != os.path.join(state, "council", "startup")
            or os.path.normpath(path) != path or path.startswith("//")
            or not re.fullmatch(r"startup-[0-9]{8}T[0-9]{6}-[0-9]{6}-[0-9]+\.log", name)):
        return None

    # On Bazzite /home is the system link to /var/home. Don't follow user-controlled links.
    if folder.startswith("/home/") and os.path.islink("/home") and os.readlink("/home") in ("var/home", "/var/home"):
        folder = "/var" + folder
    flags = os.O_DIRECTORY | os.O_NOFOLLOW | os.O_PATH
    parent = os.open("/", flags)
    try:
        for part in folder.split("/")[1:]:
            child = os.open(part, flags, dir_fd=parent)
            os.close(parent)
            parent = child
        info = os.fstat(parent)
        if info.st_uid != os.getuid() or info.st_mode & 0o077:
            return None
        # Inspect the pinned inode before opening it for I/O, even for a FIFO or device.
        fd = os.open(name, os.O_PATH | os.O_NOFOLLOW, dir_fd=parent)
    finally:
        os.close(parent)
    try:
        info = os.fstat(fd)
        if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077
                or info.st_nlink != 1 or not 0 < info.st_size <= MAX_REPORT):
            return None
        with open(f"/proc/self/fd/{fd}", "rb") as stream:
            data = stream.read(MAX_REPORT + 1)
        if len(data) == info.st_size and data.endswith(b"\n"):
            return data
    finally:
        os.close(fd)
    return None


def read_report(path, reason):
    """Summarize the last failed attempt, never earlier attempts in the same file."""
    try:
        data = private_log(path)
        if not data:
            return None
        begin = failed = state = None
        for line in data.splitlines():
            event = json.loads(line.decode("utf-8"))
            if not isinstance(event, dict) or not isinstance(event.get("stage"), str):
                return None
            stage = event["stage"]
            if stage == "begin":
                begin, failed, state = event, None, None
            elif stage == "container":
                state = event.get("state")
            elif stage == "start_failed":
                failed = event
    except (OSError, ValueError, RecursionError):
        return None

    if stage != "result" or event.get("result") != "failed" or event.get("reason") != reason:
        return None
    if not begin:
        # Bad launcher arguments are rejected before the first attempt.
        if reason == "invalid_arguments":
            return [("Step", "Check the menu entry"), ("Result", "Invalid arguments"),
                    ("Container", "Not started by this attempt"), ("Next step", "Check the installation")]
        return None
    attempt = begin.get("attempt")
    if (type(attempt) is not int or not 1 <= attempt <= 9999
            or type(event.get("attempt")) is not int or event["attempt"] != attempt):
        return None
    start, end = begin.get("elapsed_ms"), event.get("elapsed_ms")
    if type(start) is not int or type(end) is not int or not 0 <= start <= end <= 2**53:
        return None
    elapsed = f"{(end - start) / 1000:.1f} seconds"
    code = failed.get("exit_code") if failed and failed.get("reason") == reason else None
    if reason == "storage_mount_failure" and type(code) is int and 1 <= code <= 255:
        # The launcher groups passwd and group file errors under the same category.
        return [("Step", "Start the container"), ("Podman", f"Exit code {code}"),
                ("Operation", "Create temporary user or group file"),
                ("Error", "File or directory not found (ENOENT)")]
    status = "Not confirmed"
    for known in ("running", "stopped", "exited", "paused", "starting", "stopping", "restarting", "removing"):
        if state == known:
            status = known.capitalize() + " at last check"
    if reason == "container_init_timeout":
        return [("Step", "Check container readiness"), ("Container", status),
                ("Elapsed", elapsed), ("Result", "Readiness not confirmed in time")]
    return [("Attempt", str(attempt)), ("Container", status), ("Elapsed", elapsed),
            ("Result", MESSAGES.get(reason, GENERIC)[0])]


def diagnostics(path, reason):
    # O_NONBLOCK protects against a FIFO but can't bound a stalled filesystem.
    result = []
    reader = threading.Thread(target=lambda: result.append(read_report(path, reason)), daemon=True)
    reader.start()
    reader.join(2)
    return result[0] if result else None


def panel(title, rows):
    """Equal-sized pages. Only fixed or explicitly formatted fields, never log text or paths."""
    cells = ['<table width="455" cellpadding="2" cellspacing="2">',
             f'<tr><td colspan="2"><h2>{html.escape(title)}</h2></td></tr>']
    for row in rows:
        if isinstance(row, tuple):
            label, value = row
            cells.append(f'<tr><td width="100">{html.escape(label)}</td><td>{html.escape(value)}</td></tr>')
        else:
            cells.append('<tr><td colspan="2">' + (html.escape(row) or "&nbsp;") + '</td></tr>')
    return "<html>" + "".join(cells) + "</table></html>"


def message(title, cause, action):
    lines = textwrap.wrap(cause, width=42)
    return panel(title, lines + [""] * (3 - len(lines)) + [action])


def ask(body, expanded):
    # KDialog returns 1 for both the middle button and command-line errors.
    # Require its Show event before accepting any button, including Retry.
    label = "▾ Startup Diagnostics" if expanded else "▸ Startup Diagnostics"
    argv = ["kdialog", "--print-winid", "--title", "Council", "--icon", "council",
            "--yes-label", "Retry", "--no-label", label, "--cancel-label", "Close",
            "--warningyesnocancel", body]
    try:
        with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL) as child:
            ready, _, _ = select.select([child.stdout], [], [], SHOW_TIMEOUT)
            shown = ready and re.fullmatch(rb"winId: [0-9]+\s*", os.read(child.stdout.fileno(), 64))
            if not shown:
                # Only this invocation's unshown helper. A visible window waits for the user.
                if child.poll() is None:
                    child.kill()
                return None
            return child.wait()
    except OSError:
        return None


def notify(title, cause, action):
    """Give a visible next step without requiring an interactive notification server."""
    if action == WAIT:
        action = "Wait a few seconds, then reopen Council from the app menu."
    elif action == LATE:
        action = "If Council hasn’t opened, try again from the application menu."
    elif action == RECHECK:
        action = "Open Council again from the application menu to check the same instance."
    text = cause + "\n" + action
    try:
        result = subprocess.run(["notify-send", "-a", "Council", "-i", "council", "-u", "critical", title, text],
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                timeout=5)
        if result.returncode == 0:
            return 0
    except (OSError, subprocess.TimeoutExpired):
        pass
    return UNAVAILABLE


def main(argv):
    if len(argv) != 4 or set(argv[::2]) != {"--diagnostics", "--reason"}:
        return 2
    args = dict(zip(argv[::2], argv[1::2]))
    path, reason = args["--diagnostics"], args["--reason"]
    if (not os.path.isabs(path) or len(reason) > 64
            or not re.fullmatch(r"[a-z][a-z0-9]*(?:_[a-z0-9]+)*", reason)):
        return 2

    title = "Startup timed out" if reason.endswith("_timeout") and reason in MESSAGES else "Council couldn’t start"
    _, cause, action = MESSAGES.get(reason, GENERIC)
    recovery = message(title, cause, action)
    details = None
    expanded = False
    while True:
        choice = ask(details if expanded else recovery, expanded)
        if choice == 0:
            return RETRY
        if choice == 2:  # Close, Escape or window close
            return 0
        if choice != 1:
            return notify(title, cause, action)
        if details is None:
            rows = diagnostics(path, reason)
            if rows:
                details = panel("Startup Diagnostics", rows)
            else:
                details = message("Startup Diagnostics unavailable",
                                  "The startup report for this attempt is missing or can’t be shown safely.",
                                  "You can still retry or close this window.")
        expanded = not expanded


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
