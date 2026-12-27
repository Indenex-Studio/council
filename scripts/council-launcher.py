#!/usr/bin/env python3
"""Open the installed Council from the desktop, and always end with Council open or a message.

    council-launcher.py --box NAME --app ABSOLUTE_PATH

Runs on the host. `distrobox enter` waits without limit for a line in the box's log when it has to start the
box, and that line can be missing. So this starts a stopped box with Podman, looks for itself whether the box
is ready, and only then uses `distrobox enter`, which passes on the desktop's environment. Every step has a
time limit. It never stops, removes, creates or unpauses a box and never ends a running Council.
Interface, reasons and limits: docs/startup-launcher.md.
"""

import argparse
import datetime
import fcntl
import json
import os
import pwd
import re
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace

# Seconds. Tests shorten them.
T = SimpleNamespace(
    ready=120,        # from the click until the box is ready
    launch=30,        # from `distrobox enter` until Council's process is there
    stable=2,         # and stays
    open=45,          # until it answers on its socket
    late=3,           # a last look after giving up on a launch
    stall=40,         # on top of all of these: something in this program itself is stuck
    query=10, start=45,
    poll=0.25, poll_max=3,
    settle=2,         # a Council that is just closing isn't "already open"
    marker_age=60, long_running=600,
    term=3, kill=1,
)
MAX_STARTS = 3        # of the box, and only for the one storage failure known to pass
MAX_ERRORS = 3        # in a row, for answers that can't be a passing state
KEEP_LOGS = 10
MAX_LOG = 256 * 1024
MAX_OUTPUT = 4 * 1024 * 1024
PROC = "/proc"
CONTAINER_MARK = "/run/.containerenv"
RETRY = 10            # the dialog's exit code

BOX = "The box Council runs in "
REASONS = {
    "invalid_arguments": "The menu entry starts Council with wrong arguments. Install Council again.",
    "not_on_host": "This launcher has to run on the computer itself, not inside a box.",
    "no_graphical_session": "There is no desktop session to open a window in.",
    "launcher_stalled": "Starting Council got stuck on this computer.",
    "launcher_error": "The launcher ran into an unexpected problem.",
    "state_unwritable": "Council's launcher can't write to its folder. Check free disk space.",
    "podman_missing": "Podman wasn't found on this computer.",
    "podman_unresponsive": "Podman didn't answer in time.",
    "podman_error": "Podman reported an error.",
    "distrobox_missing": "Distrobox wasn't found on this computer.",
    "container_missing": BOX + "doesn't exist.",
    "container_paused": BOX + "is paused.",
    "container_removing": BOX + "is being removed.",
    "container_transition_timeout": BOX + "didn't finish stopping or restarting.",
    "container_unhealthy": BOX + "reports that it isn't healthy.",
    "container_state_unknown": BOX + "is in a state the launcher doesn't know.",
    "container_exited": BOX + "stopped again right after it started.",
    "container_start_failed": BOX + "couldn't be started.",
    "container_start_timeout": BOX + "didn't start in time.",
    "storage_mount_failure": BOX + "couldn't be started, because its files weren't available.",
    "dependency_missing": BOX + "couldn't be started, because something it needs is missing.",
    "container_init_timeout": BOX + "started, but didn't finish setting up in time.",
    "container_user_missing": BOX + "doesn't know your user.",
    "app_missing": "Council's program can't be found or run inside its box.",
    "app_dependency_missing": "A library Council needs is missing inside its box.",
    "app_check_failed": "Council's program couldn't be checked inside its box.",
    "display_unavailable": BOX + "can't reach your desktop session.",
    "app_exited_early": "Council started, but closed again right away.",
    "launch_failed": "Council couldn't be started in its box, or closed at once.",
    "handoff_timeout": "Council didn't start in time.",
    "previous_launch_stuck": "An earlier attempt to open Council was stuck. It has been ended.",
}
STOPPED = {"configured", "created", "initialized", "exited", "stopped"}
CHANGING = {"starting", "stopping", "restarting", "removing"}


class Failed(Exception):
    """The start can't go on. `reason` is a key of REASONS."""

    def __init__(self, reason):
        super().__init__(reason)
        self.reason = reason


class Cancelled(Exception):
    """This program was asked to end."""


# ---- The log --------------------------------------------------------------------------------------


def own_folder(path):
    """Make a private folder that is really ours, or raise OSError."""
    os.makedirs(path, mode=0o700, exist_ok=True)
    info = os.lstat(path)
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid():
        raise OSError("not our folder")
    os.chmod(path, 0o700)
    if not os.access(path, os.W_OK | os.X_OK):
        raise OSError("not writable")
    return path


def state_folder():
    """Where the log and the lock live. Every launcher has to pick the same one."""
    base = os.environ.get("XDG_STATE_HOME", "")
    if not os.path.isabs(base):
        # HOME decides, as for every other program. The account's own folder only when HOME can't be one.
        home = os.environ.get("HOME", "")
        if not (os.path.isabs(home) and os.path.isdir(home)):
            home = pwd.getpwuid(os.getuid()).pw_dir
        base = os.path.join(home, ".local/state")
    choices = [os.path.join(base, "council", "startup")]
    runtime = os.environ.get("XDG_RUNTIME_DIR", "")
    if os.path.isabs(runtime):
        choices.append(os.path.join(runtime, "council-startup"))
    for path in choices:
        try:
            return own_folder(path)
        except OSError:
            continue
    return None


class Log:
    """One private file per launch. Only fixed words and numbers get in, never what a program printed."""

    WORD = re.compile(r"[a-z0-9_]{1,40}\Z")
    NAME = re.compile(r"startup-\d{8}T\d{6}-\d+\.log\Z")

    def __init__(self, folder):
        self.path, self.file, self.size = None, None, 0
        self.begin = time.monotonic()
        self.guard = threading.Lock()
        if folder is None:
            return
        path = os.path.join(folder, f"startup-{time.strftime('%Y%m%dT%H%M%S', time.gmtime())}-{os.getpid()}.log")
        try:
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
        except OSError:
            return
        self.path, self.file = path, os.fdopen(fd, "wb", buffering=0)
        try:
            for old in sorted(n for n in os.listdir(folder) if self.NAME.match(n))[:-KEEP_LOGS]:
                os.unlink(os.path.join(folder, old))
        except OSError:
            pass

    def __call__(self, stage, **fields):
        entry = {"time": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="milliseconds"),
                 "elapsed_ms": int((time.monotonic() - self.begin) * 1000), "stage": stage}
        for key, value in fields.items():
            if value is not None and not isinstance(value, (bool, int)):
                value = value if isinstance(value, str) and self.WORD.match(value) else "other"
            entry[key] = value
        line = (json.dumps(entry) + "\n").encode()
        with self.guard:
            if self.file is None or (self.size + len(line) > MAX_LOG and stage != "result"):
                return
            try:
                self.file.write(line)
                self.size += len(line)
            except OSError:
                pass  # A full disk must not keep Council from opening.


# ---- Processes ------------------------------------------------------------------------------------


def end(child, group=True):
    """End a program this launcher started. Never waits for one that can't be ended."""
    for sig, wait in ((signal.SIGTERM, T.term), (signal.SIGKILL, T.kill)):
        if child.poll() is not None:
            return
        try:
            os.killpg(child.pid, sig) if group else child.send_signal(sig)
        except OSError:
            pass
        try:
            child.wait(wait)
        except subprocess.TimeoutExpired:
            pass


def read(path):
    with open(path, "rb") as f:
        return f.read()


def processes():
    return [int(name) for name in os.listdir(PROC) if name.isdigit()]


def process_start(pid):
    """When a process began, in ticks since boot: with its pid, that names one process. None if gone."""
    try:
        after_name = read(f"{PROC}/{pid}/stat").rpartition(b")")[2].split()
        return None if after_name[0] in (b"Z", b"X") else int(after_name[19])
    except (OSError, IndexError, ValueError):
        return None


def arguments(pid):
    try:
        return [os.fsdecode(a) for a in read(f"{PROC}/{pid}/cmdline").split(b"\0")[:-1]]
    except OSError:
        return []


def children(pid):
    found = []
    for other in processes():
        try:
            if int(read(f"{PROC}/{other}/stat").rpartition(b")")[2].split()[1]) == pid:
                found.append(other)
        except (OSError, IndexError, ValueError):
            continue
    return found


def app_processes(app):
    """Council's own processes of this user, in any box or none. A box's processes show on the host."""
    def same(path):
        # The name first: looking up every program's path could touch a disk that doesn't answer.
        return (os.path.isabs(path) and os.path.basename(path) == os.path.basename(app)
                and os.path.realpath(path) == os.path.realpath(app))

    found = []
    for pid in processes():
        try:
            if os.stat(f"{PROC}/{pid}").st_uid != os.getuid():
                continue
        except OSError:
            continue
        args = arguments(pid)
        # `council mcp` and `council node` are helpers that come and go without a window (main.rs).
        if not args or args[1:2] in (["mcp"], ["node"]):
            continue
        if same(args[0]):
            found.append(pid)
            continue
        try:
            if same(os.readlink(f"{PROC}/{pid}/exe").removesuffix(" (deleted)")):
                found.append(pid)
        except OSError:
            continue
    return found


# ---- One attempt ----------------------------------------------------------------------------------


def storage_hiccup(error):
    """Podman's start failure that is known to pass: the box's own files weren't there yet when Podman
    wrote its passwd file. Everything else with exit code 125 is not retried."""
    for line in error.splitlines():
        if (re.search(r"creating temporary (passwd|group) file for container", line)
                and re.search(r"/overlay/[0-9a-zA-Z]+/merged/etc/(passwd|group): no such file or directory", line)):
            return True
    return False


def started_at(text):
    """Podman's start time as seconds since 1970, or None."""
    m = re.match(r"(\d{4}-\d\d-\d\d)[T ](\d\d:\d\d:\d\d)(?:\.\d+)?\s*(Z|[+-]\d\d:?\d\d)", str(text))
    if not m or m[1] < "1971":
        return None
    zone = "+0000" if m[3] == "Z" else m[3].replace(":", "")
    try:
        return datetime.datetime.strptime(f"{m[1]} {m[2]} {zone}", "%Y-%m-%d %H:%M:%S %z").timestamp()
    except ValueError:
        return None


class Attempt:
    """One try, from the click or a Retry. `run` returns ("opened", helper), ("already_open", None) or
    ("already_opening", None), or raises Failed."""

    def __init__(self, box, app, folder, log):
        self.box, self.app, self.folder, self.log = box, app, folder, log
        self.user = pwd.getpwuid(os.getuid()).pw_name
        self.cancel = threading.Event()
        self.lock = None

    # -- Bounded building blocks

    def sleep(self, seconds):
        if self.cancel.wait(max(0, seconds)):
            raise Cancelled

    def command(self, stage, argv, timeout, group=True, until=None):
        """Run a program to its end or its time limit. Output goes to files, because a pipe would keep
        this waiting for as long as anything the program left behind has it open."""
        begin = time.monotonic()
        if until is not None:
            timeout = max(0.1, min(timeout, until - begin))
        with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
            code = None
            try:
                child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=out, stderr=err, cwd="/",
                                         env={**os.environ, "LC_ALL": "C"}, start_new_session=True)
            except OSError:
                code = 127
            else:
                try:
                    while code is None and time.monotonic() - begin < timeout:
                        if self.cancel.is_set():
                            raise Cancelled
                        try:
                            code = child.wait(0.1)
                        except subprocess.TimeoutExpired:
                            pass
                finally:
                    end(child, group)
            texts = []
            for f in (out, err):
                f.seek(0)
                texts.append(f.read(MAX_OUTPUT).decode(errors="replace"))
        self.log(stage, exit_code=code, timed_out=code is None, took_ms=int((time.monotonic() - begin) * 1000))
        return SimpleNamespace(code=code, out=texts[0], err=texts[1])

    def inside(self, stage, *argv):
        """Run a program in the box as this user."""
        return self.command(stage, [self.podman, "exec", "--user", self.user, "--env", "LC_ALL=C", self.box, *argv],
                            T.query, until=self.ready_by)

    # -- The lock and what an interrupted launcher left

    def take_lock(self):
        """One launcher at a time. The system drops the lock with the process, so it can't go stale."""
        try:
            fd = os.open(os.path.join(self.folder, "launcher.lock"),
                         os.O_RDWR | os.O_CREAT | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
        except OSError:
            raise Failed("state_unwritable")
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            os.close(fd)
            return False
        except OSError:
            os.close(fd)
            raise Failed("state_unwritable")
        self.lock = fd
        return True

    def remember(self, pid=None):
        """Note the launch under way in the lock file, for a launcher that comes after this one was killed."""
        try:
            os.ftruncate(self.lock, 0)
            if pid is not None:
                note = {"boot": boot_id(), "pid": pid, "start": process_start(pid)}
                os.pwrite(self.lock, json.dumps(note).encode(), 0)
        except OSError:
            self.log("note", result="not_written")

    def earlier_launch(self):
        """The pid of a `distrobox enter` that an earlier, killed launcher left under way, or None."""
        try:
            note = json.loads(os.pread(self.lock, 4096, 0))
            pid, start = int(note["pid"]), int(note["start"])
            if pid > 1 and note["boot"] == boot_id() and process_start(pid) == start and os.getpgid(pid) == pid:
                return pid
        except (OSError, ValueError, KeyError, TypeError):
            pass
        return None

    def wait_for_earlier(self):
        """True if that launch opened Council after all."""
        pid = self.earlier_launch()
        if pid is None:
            return False
        self.log("earlier_launch", result="found")
        until = time.monotonic() + T.launch
        while self.earlier_launch() is not None:
            if app_processes(self.app):
                return self.already_open()
            if time.monotonic() > until:
                # It never got to Council, and it is ours: the note names this very process.
                for sig, wait in ((signal.SIGTERM, T.term), (signal.SIGKILL, T.kill)):
                    until = time.monotonic() + wait
                    if self.earlier_launch() is not None:
                        try:
                            os.killpg(pid, sig)
                        except OSError:
                            pass
                    while self.earlier_launch() is not None and time.monotonic() < until:
                        self.sleep(0.1)
                raise Failed("previous_launch_stuck")
            self.sleep(T.poll)
        return False

    def already_open(self):
        """Is a Council running, and not just on its way out?"""
        for _ in range(5):
            if not app_processes(self.app):
                return False
            self.sleep(T.settle)
            if app_processes(self.app):
                return True
        return False

    # -- The box

    def inspect(self):
        """The box's state, or None when Podman gave no usable answer."""
        r = self.command("inspect", [self.podman, "container", "inspect", self.box], T.query, until=self.ready_by)
        self.last_error = "podman_unresponsive" if r.code is None else "podman_error"
        if r.code != 0:
            if r.code is not None:
                there = self.command("exists", [self.podman, "container", "exists", self.box], T.query,
                                     until=self.ready_by)
                if there.code == 1:
                    raise Failed("container_missing")
            return None
        try:
            state = json.loads(r.out)[0]["State"]
            health = (state.get("Health") or state.get("Healthcheck") or {}).get("Status") or "none"
            s = SimpleNamespace(status=str(state["Status"]).lower(), health=str(health).lower(),
                                pid=int(state.get("Pid") or 0), started=state.get("StartedAt"),
                                exit_code=int(state.get("ExitCode") or 0))
        except (ValueError, KeyError, IndexError, TypeError, AttributeError):
            return None
        self.log("container", state=s.status, health=s.health, container_exit_code=s.exit_code)
        return s

    def start(self):
        """One `podman start`. True if it worked, None if it is unknown, else the reason it didn't."""
        self.starts += 1
        self.log("start", attempt=self.starts)
        # Only the client is ended at the time limit, and politely first. What it has started stays.
        r = self.command("start", [self.podman, "start", self.box], T.start, group=False, until=self.ready_by)
        if r.code == 0:
            return True
        if r.code is None:
            return None
        if storage_hiccup(r.err):
            reason = "storage_mount_failure"
        elif re.search(r"no such file or directory|executable file.* not found", r.err, re.I):
            reason = "dependency_missing"
        else:
            reason = "container_start_failed"
        self.log("start_failed", reason=reason, attempt=self.starts, exit_code=r.code)
        return reason

    def setup_done(self, s):
        """What shows that Distrobox finished setting up the box, or None. Never the box's log."""
        # At the end of its setup, Distrobox's script goes into a loop around `sleep 15`.
        for child in children(s.pid) if s.pid > 1 else []:
            args = arguments(child)
            if len(args) == 2 and os.path.basename(args[0]) == "sleep" and args[1] == "15":
                return "keepalive"
        try:
            self.own_init = read(f"{PROC}/{s.pid}/comm").strip() in (b"systemd", b"init")
        except OSError:
            pass
        if self.own_init:
            r = self.inside("init_system", "systemctl", "is-system-running")
            if r.out.strip() in ("running", "degraded"):
                return "init_system"
        began = started_at(s.started)
        age = time.time() - began if began else 0
        if age >= T.long_running:
            return "long_running"
        if age >= T.marker_age:
            # Written on every start once the user is set up; hooks of the user's own may still follow.
            r = self.inside("marker", "stat", "-c", "%Y", "/etc/passwd.done")
            if r.code == 0 and r.out.strip().isdigit() and int(r.out) >= int(began):
                return "setup_marker"
        return None

    def app_problem(self):
        """Why Council can't run in the box as this user, or None. Doesn't run Council."""
        def broken(r):
            return "podman_unresponsive" if r.code is None else "podman_error" if r.code == 125 else None

        r = self.inside("user", "id", "-u")
        if r.code != 0 or r.out.strip() != str(os.getuid()):
            return "podman_unresponsive" if r.code is None else "container_user_missing"
        r = self.inside("app_file", "test", "-x", self.app)
        if r.code != 0:
            return broken(r) or ("app_missing" if r.code == 1 else "app_check_failed")
        r = self.inside("app_libraries", "ldd", self.app)
        if broken(r):
            return broken(r)
        # 126 and 127: the box has no ldd, which says nothing about Council.
        if r.code not in (126, 127) and "not found" in r.out + r.err:
            return "app_dependency_missing"
        display = os.environ.get("WAYLAND_DISPLAY")
        if display:
            display = os.path.join(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}", display)
            r = self.inside("display", "test", "-S", display)
            if r.code != 0 and not os.environ.get("DISPLAY"):
                return broken(r) or "display_unavailable"
        return None

    def make_ready(self):
        """Return once the box runs, is set up and can run Council. Starts it if it is stopped."""
        self.starts = 0
        started = False           # by us, for sure
        unsure = False            # a start hit its time limit: never add a second one to it
        waiting_for = "container_init_timeout"
        errors, wait = 0, T.poll
        same_problem = (None, 0)

        while True:
            if time.monotonic() >= self.ready_by:
                raise Failed(waiting_for)
            s = self.inspect()
            known = s is not None and s.status in STOPPED | CHANGING | {"running", "paused"}
            errors = 0 if known else errors + 1
            if not known:
                if s is not None:
                    self.last_error = "container_state_unknown"
                if errors >= MAX_ERRORS:
                    raise Failed(self.last_error)
                waiting_for = self.last_error
            elif s.status == "paused":
                raise Failed("container_paused")
            elif s.status in CHANGING:
                waiting_for = "container_removing" if s.status == "removing" else "container_transition_timeout"
            elif s.status in STOPPED:
                if started:
                    raise Failed("container_exited")
                waiting_for = "container_start_timeout"
                if not unsure:
                    result = self.start()
                    wait = T.poll
                    started, unsure = result is True, result is None
                    if isinstance(result, str):
                        now = self.inspect()
                        # Something else may have started it at the same moment.
                        if now is None or now.status in STOPPED:
                            if result != "storage_mount_failure" or self.starts >= MAX_STARTS:
                                raise Failed(result)
                            waiting_for = result
                            wait = T.poll * 4 ** self.starts
                    else:
                        continue
            elif s.health == "unhealthy":
                waiting_for = "container_unhealthy"
            elif s.health == "starting":
                waiting_for = "container_init_timeout"
            else:
                done = self.setup_done(s)
                if not done:
                    waiting_for = "container_init_timeout"
                else:
                    problem = self.app_problem()
                    self.log("ready_check", evidence=done, problem=problem)
                    if problem is None:
                        now = self.inspect()
                        if now and (now.status, now.pid, now.started) == ("running", s.pid, s.started):
                            return
                        waiting_for = "container_transition_timeout"
                    else:
                        waiting_for = problem
                        count = same_problem[1] + 1 if same_problem[0] == problem else 1
                        same_problem = (problem, count)
                        # The box is set up, so these don't pass by waiting.
                        if count >= MAX_ERRORS and problem in ("app_missing", "app_dependency_missing",
                                                               "container_user_missing"):
                            raise Failed(problem)
            self.sleep(min(wait, self.ready_by - time.monotonic()))
            wait = min(wait * 1.6, T.poll_max)

    # -- Council

    def socket_file(self):
        """Which file Council's socket is right now, or None."""
        try:
            info = os.stat(self.socket)
            return (info.st_dev, info.st_ino, info.st_mtime_ns)
        except OSError:
            return None

    def answers(self, before):
        now = self.socket_file()
        if now is None or now == before:
            return False
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(1)
            try:
                s.connect(self.socket)
                return True
            except OSError:
                return False

    def hand_over(self):
        """Start Council through `distrobox enter`, and see that it is really there."""
        before = self.socket_file()
        env = {**os.environ, "DBX_CONTAINER_MANAGER": "podman",
               # If the box vanished this instant, distrobox must not make a new one: it asks, and gets no answer.
               "DBX_NON_INTERACTIVE": "0"}
        try:
            # Council's own output goes where the menu entry's always went.
            helper = subprocess.Popen([self.distrobox, "enter", self.box, "--", self.app], env=env,
                                      stdin=subprocess.DEVNULL, start_new_session=True)
        except OSError:
            raise Failed("launch_failed")
        self.remember(helper.pid)
        self.log("launch")
        seen = False
        try:
            seen = self.see_process(helper)
        finally:
            # Not once Council is there: from then on nothing here may end anything.
            if not seen and not app_processes(self.app):
                end(helper)
            self.remember()
        self.log("handed_over")

        until = time.monotonic() + T.open
        while not self.own_init:   # Such a box has its own runtime folder, so the socket doesn't show here.
            if self.answers(before):
                self.log("opened")
                break
            if not app_processes(self.app) and not self.back_again():
                try:
                    code = helper.wait(T.late)
                except subprocess.TimeoutExpired:
                    code = None
                self.log("closed", exit_code=code)
                if code != 0:
                    raise Failed("app_exited_early")
                break
            if time.monotonic() >= until:
                self.log("not_yet_open")
                notify("Council is running, but its window isn't ready yet. Give it a moment.")
                break
            self.sleep(T.poll)
        return helper

    def back_again(self):
        """Council restarts itself after an update. The new one may take a moment to show."""
        until = time.monotonic() + T.late
        while time.monotonic() < until:
            self.sleep(0.1)
            if app_processes(self.app):
                return True
        return False

    def see_process(self, helper):
        until = time.monotonic() + T.launch
        since, was_there = None, False
        while True:
            now = time.monotonic()
            if app_processes(self.app):
                since, was_there = since or now, True
                if now - since >= T.stable:
                    return True
            else:
                since = None
                code = helper.poll()
                if code is not None and not self.back_again():
                    self.log("helper_ended", exit_code=code)
                    raise Failed("app_exited_early" if was_there else "launch_failed")
                if now >= until:
                    # End the launch, then look once more: Council may have started at the last moment.
                    self.log("launch_timed_out")
                    end(helper)
                    if self.back_again():
                        return True
                    raise Failed("handoff_timeout")
            self.sleep(0.1)

    def run(self):
        self.ready_by = time.monotonic() + T.ready
        self.own_init = False
        if os.path.exists(CONTAINER_MARK):
            raise Failed("not_on_host")
        if not (os.environ.get("WAYLAND_DISPLAY") or os.environ.get("DISPLAY")):
            raise Failed("no_graphical_session")
        self.socket = os.path.join(os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{os.getuid()}",
                                   "council", "mcp.sock")
        if self.folder is None:
            raise Failed("state_unwritable")
        if not self.take_lock():
            return "already_opening", None
        try:
            if self.already_open() or self.wait_for_earlier():
                return "already_open", None
            self.podman = find("podman")
            self.distrobox = find("distrobox")
            for name, path in (("podman", self.podman), ("distrobox", self.distrobox)):
                if path is None:
                    raise Failed(name + "_missing")
            self.make_ready()
            # A Council that was restarting, or was opened another way, may have come up meanwhile.
            if self.already_open():
                return "already_open", None
            return "opened", self.hand_over()
        finally:
            os.close(self.lock)


def boot_id():
    try:
        return read(f"{PROC}/sys/kernel/random/boot_id").decode().strip()
    except OSError:
        return ""


def find(name):
    """A program on PATH, or where the Distrobox installers put it: a menu entry's PATH can be short."""
    home = os.path.expanduser("~/.local/bin")
    return shutil.which(name) or shutil.which(name, path=f"{home}:/usr/local/bin:/usr/bin")


# ---- What the user sees ---------------------------------------------------------------------------


def notify(text):
    """A passing message. Nice to have, so nothing depends on it and it can't hold anything up."""
    print(f"council-launcher: {text}", file=sys.stderr)
    for argv in (["notify-send", "-a", "Council", "Council", text],
                 ["kdialog", "--title", "Council", "--passivepopup", text, "8"]):
        path = shutil.which(argv[0])
        if path is None:
            continue
        try:
            child = subprocess.Popen([path, *argv[1:]], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                     stderr=subprocess.DEVNULL, start_new_session=True)
        except OSError:
            continue
        try:
            if child.wait(5) == 0:
                return
        except subprocess.TimeoutExpired:
            end(child)


def show(argv, **output):
    """Show a window and wait for the person. Returns its exit code, or None if it can't be started."""
    try:
        child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, **output)
    except OSError:
        return None
    try:
        return child.wait()
    finally:
        end(child, group=False)


def report(reason, log):
    """Tell the user why Council didn't open. True if they chose Retry."""
    if log.path is not None:
        dialog = os.path.join(os.path.dirname(os.path.realpath(__file__)), "council-startup-dialog.py")
        if os.path.isfile(dialog):
            code = show([sys.executable, dialog, "--diagnostics", log.path, "--reason", reason])
            log("dialog", exit_code=code)
            if code in (0, RETRY):
                return code == RETRY
        else:
            log("dialog", exit_code=None)
    text = f"Council didn't open. {REASONS[reason]}\n\nOpen Council again to retry."
    if log.path is not None:
        text += f"\n\nDetails: {log.path}"
    print(f"council-launcher: {reason}: {text}", file=sys.stderr)
    quiet = {"stdout": subprocess.DEVNULL, "stderr": subprocess.DEVNULL}
    for argv in (["kdialog", "--title", "Council", "--error", text],
                 ["zenity", "--error", "--no-markup", "--title=Council", f"--text={text}"],
                 ["xmessage", "-center", text],
                 ["notify-send", "-a", "Council", "-u", "critical", "Council didn't open", text]):
        path = shutil.which(argv[0])
        if path is None:
            continue
        begin = time.monotonic()
        code = show([path, *argv[1:]], **quiet)
        # Closing a window can also give a non-zero code. One that failed to appear ends at once.
        if code == 0 or (code is not None and time.monotonic() - begin > 1.5):
            log("fallback", tool=argv[0].replace("-", "_"))
            break
    else:
        log("fallback", tool="none")
    return False


# ---- Main -----------------------------------------------------------------------------------------


def supervise(attempt):
    """Run an attempt with a time limit of its own, for a system call in this program that never returns."""
    box = {}

    def work():
        try:
            box["result"] = attempt.run()
        except (Failed, Cancelled) as e:
            box["error"] = e
        except Exception as e:  # noqa: BLE001 - the user has to see something
            attempt.log("error", kind=re.sub(r"[^a-z]", "", type(e).__name__.lower()))
            box["error"] = Failed("launcher_error")

    thread = threading.Thread(target=work, daemon=True)
    thread.start()
    try:
        thread.join(T.ready + T.launch + T.stable + T.open + T.late + T.stall)
    except BaseException:
        attempt.cancel.set()
        thread.join(2 * (T.term + T.kill))
        raise
    if thread.is_alive():
        attempt.cancel.set()
        raise Failed("launcher_stalled")
    if "error" in box:
        raise box["error"]
    return box["result"]


class Arguments(argparse.ArgumentParser):
    def error(self, message):
        raise ValueError(message)


def parse(argv):
    p = Arguments(description="Open the installed Council.", allow_abbrev=False)
    p.add_argument("--box", required=True)
    p.add_argument("--app", required=True)
    a = p.parse_args(argv)
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,127}", a.box):
        raise ValueError("--box isn't a box's name")
    # `distrobox enter` puts this into a shell command, so nothing a shell would read is allowed.
    if not re.fullmatch(r"/[A-Za-z0-9_./@+:,=-]{1,1023}", a.app) or os.path.normpath(a.app) != a.app:
        raise ValueError("--app isn't a plain absolute path")
    return a


def stop(signum, _frame):
    raise SystemExit(128 + signum)


def main(argv=None):
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, stop)
    folder = state_folder()
    log = Log(folder)
    try:
        args = parse(argv)
    except ValueError as e:
        print(f"council-launcher: {e}", file=sys.stderr)
        log("result", result="failed", reason="invalid_arguments")
        report("invalid_arguments", log)
        return 2
    tries = 0
    while True:
        tries += 1
        log("begin", attempt=tries)
        try:
            result, helper = supervise(Attempt(args.box, args.app, folder, log))
        except Failed as e:
            log("result", result="failed", reason=e.reason, attempt=tries)
            if report(e.reason, log):
                continue
            return 1
        log("result", result=result, attempt=tries)
        if result == "already_open":
            notify("Council is already open, or still closing.")
        elif result == "already_opening":
            notify("Council is already opening.")
        else:
            # Stay as long as Council does, as `distrobox enter` did: the desktop may end what is left of a
            # menu entry when its first process ends.
            log("ended", exit_code=helper.wait())
        return 0


if __name__ == "__main__":
    sys.exit(main())
