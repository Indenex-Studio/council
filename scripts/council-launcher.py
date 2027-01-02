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
import ctypes
import datetime
import fcntl
import json
import os
import pwd
import queue
import re
import shutil
import signal
import socket
import stat
import struct
import subprocess
import sys
import tempfile
import threading
import time
import uuid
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
    account=5,        # to look up the user's account, which can depend on a server
    poll=0.25, poll_max=3,
    settle=2,         # a Council that is just closing isn't "already open"
    term=3, kill=1,
    watch=1, linger=10,  # how often to look whether Council is still there, and how long its helper may outlive it
    write=2,          # for the log and this program's own output, which must never hold anything up
)
MAX_STARTS = 3        # of the box, and only for the one storage failure known to pass
MAX_ERRORS = 3        # in a row, for answers that can't be a passing state
KEEP_LOGS = 10
MAX_LOG = 256 * 1024
SUMMARY = 30          # seconds between lines that only say how often an unchanged answer came again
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
    "state_unwritable": "Council's launcher can't write to this login's runtime folder, which it needs.",
    "account_lookup_failed": "Your user account couldn't be looked up on this computer.",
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
    "app_exited_early": "Council started, but closed again before it was open.",
    "app_not_ready": "Council is running, but its window didn't get ready. It was left alone.",
    "launch_failed": "Council couldn't be started in its box, or closed at once.",
    "handoff_timeout": "Council didn't start in time.",
    "handoff_uncertain": "Council didn't start in time, and that launch can't be ended. It may still open.",
    "previous_launch_stuck": "An earlier attempt to open Council was stuck. It has been ended.",
}
STOPPED = {"configured", "created", "initialized", "exited", "stopped"}
CHANGING = {"starting", "stopping", "restarting", "removing"}
HEALTH = {"none", "healthy", "starting", "unhealthy"}
MARK = "COUNCIL_LAUNCH"  # in the environment of everything a launch starts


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


def account(seconds):
    """The user's entry in the account database, or None. It can come from a server that doesn't answer."""
    def look():
        try:
            return pwd.getpwuid(os.getuid())
        except (KeyError, OSError):
            return None
    return within(seconds, look)


def runtime_folder():
    """This login's runtime folder, which Council's own socket is in too."""
    path = os.environ.get("XDG_RUNTIME_DIR", "")
    return path if os.path.isabs(path) else f"/run/user/{os.getuid()}"


def lock_folder():
    """Where the lock and the note about a launch live: always here, or nowhere. A second choice would let two
    launchers miss each other. Raises OSError."""
    if os.stat(runtime_folder()).st_uid != os.getuid():
        raise OSError("not our folder")
    return own_folder(os.path.join(runtime_folder(), "council-startup"))


def state_folder():
    """Where the log goes, or None."""
    base = os.environ.get("XDG_STATE_HOME", "")
    if not os.path.isabs(base):
        # HOME decides, as for every other program. The account's own folder only when HOME can't be one.
        home = os.environ.get("HOME", "")
        if not (os.path.isabs(home) and os.path.isdir(home)):
            entry = account(T.account)
            home = entry and entry.pw_dir
        base = home and os.path.join(home, ".local/state")
    for choose in (lambda: own_folder(os.path.join(base, "council", "startup")), lock_folder)[0 if base else 1:]:
        try:
            return choose()
        except OSError:
            continue
    return None


class Log:
    """One private file per launch. Only fixed words and numbers get in, never what a program printed."""

    WORD = re.compile(r"[a-z0-9_]{1,40}\Z")
    # What is asked again and again while waiting. Everything else is a step of the start, and always written.
    PROBES = {"inspect", "exists", "container", "init_system", "ready_check", "user", "app_file", "app_libraries",
              "display"}
    NAME = re.compile(r"startup-\d{8}T\d{6}(-\d+)+\.log\Z")

    def __init__(self, folder):
        self.path, self.file, self.size = None, None, 0
        self.begin = time.monotonic()
        self.lines = queue.SimpleQueue()
        self.asked, self.turn = {}, threading.Lock()  # the last answer to each probe
        if folder is None:
            return
        now = datetime.datetime.now(datetime.timezone.utc)
        path = os.path.join(folder, f"startup-{now:%Y%m%dT%H%M%S-%f}-{os.getpid()}.log")
        try:
            fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600)
        except OSError:
            return
        self.path, self.file = path, fd
        try:
            # Held for as long as this launcher lives: its message may be showing this very file.
            fcntl.flock(fd, fcntl.LOCK_SH | fcntl.LOCK_NB)
            for old in sorted(n for n in os.listdir(folder) if self.NAME.match(n))[:-KEEP_LOGS]:
                self.drop(os.path.join(folder, old))
        except OSError:
            pass
        threading.Thread(target=self.write, daemon=True).start()

    @staticmethod
    def drop(path):
        """Remove an old log, unless its launcher is still there."""
        try:
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC)
        except OSError:
            return
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            os.unlink(path)
        except OSError:
            pass
        finally:
            os.close(fd)

    def write(self):
        """Only this thread touches the file, so a disk that doesn't answer stops nothing else."""
        while True:
            item = self.lines.get()
            if isinstance(item, threading.Event):
                item.set()
                continue
            try:
                os.write(self.file, item)
            except OSError:
                pass  # A full disk must not keep Council from opening.

    def flush(self):
        """Give the lines so far a moment to reach the file."""
        if self.file is not None:
            done = threading.Event()
            self.lines.put(done)
            done.wait(T.write)

    def __call__(self, stage, **fields):
        """Write a step. A probe with the same answer as last time is only counted. The count is written as
        `repeated` every SUMMARY seconds, when the answer changes, and before any other step."""
        with self.turn:
            if stage not in self.PROBES:
                for probe in self.asked:
                    self.count(probe)
                self.asked.clear()
                self.put(stage, fields)
                return
            answer = {k: v for k, v in fields.items() if k != "took_ms"}
            last = self.asked.get(stage)
            if last is not None and last.answer == answer:
                last.held += 1
                if time.monotonic() - last.at >= SUMMARY:
                    self.count(stage)
                return
            if last is not None:
                self.count(stage)
            self.asked[stage] = SimpleNamespace(answer=answer, held=0, at=time.monotonic())
            self.put(stage, fields)

    def count(self, probe):
        last = self.asked[probe]
        if last.held:
            self.put(probe, {**last.answer, "repeated": last.held})
            last.held, last.at = 0, time.monotonic()

    def put(self, stage, fields):
        entry = {"time": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="milliseconds"),
                 "elapsed_ms": int((time.monotonic() - self.begin) * 1000), "stage": stage}
        for key, value in fields.items():
            if value is not None and not isinstance(value, (bool, int)):
                value = value if isinstance(value, str) and self.WORD.match(value) else "other"
            entry[key] = value
        line = (json.dumps(entry) + "\n").encode()
        if self.file is None or (self.size + len(line) > MAX_LOG and stage != "result"):
            return
        self.size += len(line)
        self.lines.put(line)


def within(seconds, work, default=None):
    """Do something that could block for good in a thread of its own, and go on without it if it does."""
    done = []

    def run():
        try:
            done.append(work())
        except Exception:  # noqa: BLE001 - as good as no answer. Python would write it to the error output.
            pass

    thread = threading.Thread(target=run, daemon=True)
    thread.start()
    thread.join(seconds)
    return done[0] if done else default


def say(text):
    """To this program's error output. That can be a journal that is too busy to take it."""
    def work():
        try:
            os.write(2, f"council-launcher: {text}\n".encode())
        except OSError:
            pass
    within(T.write, work)


# ---- Processes ------------------------------------------------------------------------------------


def read(path):
    with open(path, "rb") as f:
        return f.read()


def processes():
    return [int(name) for name in os.listdir(PROC) if name.isdigit()]


def status(pid):
    """(parent, group, session, start) of a process that still runs, or None. The start is in ticks since boot:
    with its pid, it names one process."""
    try:
        f = read(f"{PROC}/{pid}/stat").rpartition(b")")[2].split()
        return None if f[0] in (b"Z", b"X") else (int(f[1]), int(f[2]), int(f[3]), int(f[19]))
    except (OSError, IndexError, ValueError):
        return None


def arguments(pid):
    try:
        return [os.fsdecode(a) for a in read(f"{PROC}/{pid}/cmdline").split(b"\0")[:-1]]
    except OSError:
        return []


def children(pid):
    return [other for other in processes() if (status(other) or (0,))[0] == pid]


def group(leader):
    """What still runs of a program that this launcher started as the leader of its own session. The leader
    itself can be long gone."""
    return [pid for pid in processes() if (status(pid) or (0,) * 4)[1:3] == (leader, leader)]


def end(child, only=None):
    """End a program that this launcher started, and what it left in its process group. With `only`, just those
    that carry these arguments. Never waits for one that can't be ended. True if nothing is left."""
    def left():
        child.poll()
        return [pid for pid in group(child.pid) if only is None or arguments(pid)[-len(only):] == only]

    for sig, wait in ((signal.SIGTERM, T.term), (signal.SIGKILL, T.kill)):
        until = time.monotonic() + wait
        for pid in left():
            try:
                os.kill(pid, sig)
            except OSError:
                pass
        while left():
            if time.monotonic() >= until:
                break
            time.sleep(0.02)
        else:
            return True
    return not left()


def adopt(on):
    """While on, a process whose parent ends becomes this one's child and not the system's (Linux's "child
    subreaper"). So nothing that a launch starts can leave this program's family tree unseen."""
    try:
        ctypes.CDLL(None).prctl(36, int(on), 0, 0, 0)
    except (OSError, AttributeError):
        pass  # Then the mark in the environment has to do.


def reap(helper):
    """Clear away adopted processes that have ended. `helper` keeps its exit code for its own wait."""
    try:
        while True:
            ended = os.waitid(os.P_ALL, 0, os.WEXITED | os.WNOHANG | os.WNOWAIT)
            if ended is None or ended.si_pid == helper.pid:
                return
            os.waitpid(ended.si_pid, 0)
    except OSError:
        pass


def keeps_box(args):
    """Podman's own keepers belong to the box or to all of Podman, not to a launch, and stay when it ends."""
    name = os.path.basename(args[0]) if args else ""
    return name == "catatonit" or name == "conmon" and not any(a.startswith("--exec") for a in args)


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
        # These are helpers that come and go without a window (main.rs).
        if not args or args[1:2] in (["mcp"], ["node"], ["shortcut"]):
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


class Launch:
    """One `distrobox enter`, as noted in the lock file: the helper's pid, the mark that its environment
    carries, every process found to belong to it, and whether Council was seen.

    The file gets a line before the launch, with no pid, and another one whenever more is known. So when the disk
    fills up in between, what was written before still says that there was a launch."""

    def __init__(self, pid, mark, known=(), seen=False):
        self.pid, self.mark, self.known, self.seen = pid, mark, dict(known), seen
        self.noted = False  # does the file say all of this?
        self.first = None   # where the file's first line ends

    @classmethod
    def load(cls, text, changed):
        """The launch in a lock file last changed at that time. None if there is none that can still be under way."""
        last, broken = None, False
        for line in text.split(b"\n")[:-1]:  # Without its line end, a line wasn't written completely.
            if not line:
                continue
            try:
                note = json.loads(line)
                known = [(int(pid), int(start)) for pid, start in note["known"]]
                if not isinstance(note["pid"], int) or not re.fullmatch(r"[0-9a-f]{32}", note["mark"]):
                    raise ValueError
                last = (note["boot"], cls(note["pid"], note["mark"], known, note["seen"] is True))
            except (ValueError, KeyError, TypeError):
                broken = True
        if last is None:
            if broken and changed > time.time() - time.clock_gettime(time.CLOCK_BOOTTIME):
                raise Failed("handoff_uncertain")
            return None
        last[1].noted, last[1].first = True, text.index(b"\n", 1) + 1
        return last[1] if last[0] == boot_id() else None

    def text(self):
        return b"\n" + json.dumps({"boot": boot_id(), "pid": self.pid, "mark": self.mark,
                                   "known": list(self.known.items()), "seen": self.seen}).encode() + b"\n"


def boot_id():
    try:
        return read(f"{PROC}/sys/kernel/random/boot_id").decode().strip()
    except OSError:
        return ""


def keep():
    """What outlasts one try: the helper of a Council that runs but isn't confirmed, a `podman start` that
    couldn't be ended, the last try's end, the mark of this launcher's own launch, the pids of other programs
    started here, the launch that may still be under way, and the lock, if the lock file couldn't tell others
    about that launch."""
    return SimpleNamespace(helper=None, start=None, done=None, mark=None, own=set(), launch=None, lock=None)


class Attempt:
    """One try, from the click or a Retry. `run` returns ("opened", helper), ("already_open", None) or
    ("already_opening", None), or raises Failed. `kept` lives on from one try to the next (see `keep`)."""

    def __init__(self, box, app, log, kept=None, begin=None):
        self.box, self.app, self.log = box, app, log
        self.kept = kept or keep()
        self.ready_by = (begin or time.monotonic()) + T.ready
        self.cancel = threading.Event()
        self.lock = None
        self.adopting = False

    # -- Bounded building blocks

    def sleep(self, seconds):
        if self.cancel.wait(max(0, seconds)):
            raise Cancelled

    def in_time(self, until):
        """Right before anything is started: may it still be?"""
        self.sleep(0)
        return time.monotonic() < until

    def command(self, stage, argv, timeout, only=None):
        """Run a program to its end, its time limit, or the one for getting ready. Past that one it isn't even
        started. Output goes to files, because a pipe would keep
        this waiting for as long as anything the program left behind has it open. `cut` in the answer means that
        not the program's own limit ended it, but the one for everything: that says nothing about the program."""
        begin, child, ended = time.monotonic(), None, True
        until = min(begin + timeout, self.ready_by)
        with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
            code = None
            try:
                if self.in_time(self.ready_by):
                    child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=out, stderr=err, cwd="/",
                                             env={**os.environ, "LC_ALL": "C"}, start_new_session=True)
            except OSError:
                code = 127
            if child is not None:
                self.kept.own.add(child.pid)
                try:
                    while code is None and time.monotonic() < until:
                        if self.cancel.is_set():
                            raise Cancelled
                        try:
                            code = child.wait(0.1)
                        except subprocess.TimeoutExpired:
                            pass
                finally:
                    if code is None:
                        ended = end(child, only)
            texts = []
            for f in (out, err):
                f.seek(0)
                texts.append(f.read(MAX_OUTPUT).decode(errors="replace"))
        self.log(stage, exit_code=code, timed_out=code is None, took_ms=int((time.monotonic() - begin) * 1000))
        return SimpleNamespace(code=code, out=texts[0], err=texts[1], cut=code is None and until == self.ready_by,
                               child=None if ended or code is not None else child)

    def inside(self, stage, *argv):
        """Run a program in the box as this user."""
        return self.command(stage, [self.podman, "exec", "--user", self.user, "--env", "LC_ALL=C", self.box, *argv],
                            T.query)

    # -- The lock and what an interrupted launcher left

    def take_lock(self):
        """One launcher at a time. The system drops the lock with the process, so it can't go stale."""
        if self.kept.lock is not None:
            self.lock, self.kept.lock = self.kept.lock, None
            return True
        try:
            fd = os.open(os.path.join(lock_folder(), "launcher.lock"),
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
        # While the lock was free, another launcher may have dealt with that launch, or made one of its own.
        self.kept.launch = None
        return True

    def drop_lock(self):
        """Let other launchers go on, unless a launch may be under way that the lock file doesn't fully tell
        them about. Then this one has to stay and keep them out."""
        if self.kept.launch is not None and not self.kept.launch.noted:
            self.kept.lock = self.lock
        else:
            os.close(self.lock)
        self.lock = None

    def remember(self, launch):
        """Add to the lock file what is known of a launch. If that fails, cut the file back to what stays true:
        that a launch began, or nothing once its Council was seen. Cutting needs no room on the disk."""
        try:
            text, at = launch.text(), os.fstat(self.lock).st_size
            while text:
                done = os.pwrite(self.lock, text, at)
                text, at = text[done:], at + done
            launch.noted, launch.first = True, launch.first or at
        except OSError:
            if launch.noted or not launch.known:
                self.log("note", result="not_written")
            launch.noted = False
            try:
                if launch.seen:
                    os.ftruncate(self.lock, 0)
                    launch.noted = True  # There is nothing left that another launcher has to know.
                elif launch.first:
                    os.ftruncate(self.lock, launch.first)
            except OSError:
                pass
        return launch.noted

    def settled(self):
        """Nothing of the last launch is left."""
        self.kept.launch = None
        try:
            os.ftruncate(self.lock, 0)
        except OSError:
            self.log("note", result="not_cleared")

    def earlier(self):
        """The launch that may still be under way, from this launcher's last try or from the lock file."""
        if self.kept.launch is None:
            try:
                info = os.fstat(self.lock)
                self.kept.launch = Launch.load(os.pread(self.lock, info.st_size, 0), info.st_mtime)
            except OSError:
                raise Failed("handoff_uncertain")
        return self.kept.launch

    def guard(self):
        """Stay with a launch that the lock file doesn't tell others about, until it is over or noted after all."""
        self.lock, self.kept.lock = self.kept.lock, None
        self.log("guarding")
        while True:
            launch = self.kept.launch
            left = any(self.under_way(launch))
            if app_processes(self.app):
                launch.seen = True
                self.remember(launch)
                break
            if not left:
                self.settled()
                break
            if launch.noted or self.remember(launch):
                break
            time.sleep(T.watch)
        os.close(self.lock)

    def finish(self):
        """After Council and its helper have ended: clear the note, unless another launcher is at work."""
        try:
            if self.take_lock():
                launch = self.earlier()
                if launch is not None and launch.mark == self.kept.mark:
                    self.settled()
                os.close(self.lock)
        except Failed:
            pass

    def under_way(self, launch):
        """The processes of a launch that can still turn into Council: (in the helper's own group on the host,
        and anywhere else). What belongs to it carries its mark, which `distrobox enter` passes into the box, or
        descends from it, whatever it looks like and whatever became of its environment."""
        council = set(app_processes(self.app))
        table = {pid: state for pid in processes() if (state := status(pid))}
        wanted = f"{MARK}={launch.mark}".encode()

        def marked(pid):
            try:
                return wanted in read(f"{PROC}/{pid}/environ").split(b"\0")
            except OSError:
                return False

        found, below = set(), {}
        for pid, state in table.items():
            below.setdefault(state[0], []).append(pid)
        todo = [pid for pid, state in table.items() if launch.known.get(pid) == state[3] or marked(pid)
                or self.adopting and state[0] == os.getpid() and pid not in self.kept.own]
        while todo:
            pid = todo.pop()
            if pid in found or pid in council or keeps_box(arguments(pid)):
                continue
            found.add(pid)
            todo += below.get(pid, [])

        if not council and not launch.seen:
            now = {pid: table[pid][3] for pid in found}
            if now and not launch.pid:  # Noted before it began. The helper came first, and leads its group.
                launch.pid = table[min(now, key=now.get)][1]
            if not now.items() <= launch.known.items():
                launch.known.update(now)
                launch.noted = False
            if launch.known and not launch.noted:
                self.remember(launch)
        host = [pid for pid in found if table[pid][1] == launch.pid]
        box = found.difference(host)
        if launch.seen:
            # Council was there, so most of the rest is what it started and left: its helpers and the CLIs.
            box = [pid for pid in box if any(a.strip("'\" ") == self.app for a in arguments(pid)[1:])]
        return host, list(box)

    def settle_earlier(self):
        """Deal with a launch that didn't come to an end. True if it opened Council after all. Returns only
        when nothing of it is left, so that a new launch can't make a second Council."""
        launch = self.earlier()
        if launch is None:
            return False
        if not any(self.under_way(launch)):
            if not launch.pid and not launch.seen:
                # It was about to begin, and nobody could write down what became of it. Nothing to be seen
                # doesn't mean that nothing is there.
                raise Failed("handoff_uncertain")
            self.settled()
            return self.already_open()
        self.log("earlier_launch", result="found")
        until = time.monotonic() + T.launch
        while self.kept.launch and any(self.under_way(launch)) and not app_processes(self.app):
            if launch.seen:
                self.give_up(launch)  # Its Council has come and gone: only a stuck helper is left.
                break
            if time.monotonic() > until:
                self.give_up(launch)
                if not app_processes(self.app):
                    raise Failed("previous_launch_stuck")
            self.sleep(T.poll)
        return self.already_open()

    def give_up(self, launch):
        """End a launch on the host's side while Council isn't there. What already runs in the box can't be
        ended safely, as it may be turning into Council, so then nothing else may be launched."""
        for sig, wait in ((signal.SIGTERM, T.term), (signal.SIGKILL, T.kill), (None, T.late)):
            until = time.monotonic() + wait
            for pid in self.under_way(launch)[0] if sig else []:
                try:
                    os.kill(pid, sig)
                except OSError:
                    pass
            while time.monotonic() < until:
                # Even with nothing left to see, look on for a moment in the last round.
                if app_processes(self.app) or sig and not self.under_way(launch)[0]:
                    break
                time.sleep(0.05)
        left = any(self.under_way(launch))
        if app_processes(self.app):
            return
        if left:
            raise Failed("handoff_uncertain")
        self.settled()

    # -- Is Council there?

    def answers(self):
        """Does a Council process itself answer on Council's socket? Looked up in Council's own view of the
        files, because a box can have a runtime folder of its own."""
        council = app_processes(self.app)
        for root in [f"{PROC}/{pid}/root" for pid in council] + [""]:
            with socket.socket(socket.AF_UNIX) as s:
                s.settimeout(1)
                try:
                    s.connect(root + self.socket)
                    peer = struct.unpack("3i", s.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))[0]
                except OSError:
                    continue
                if peer in council:
                    return True
        return False

    def already_open(self):
        """Is a Council running, open, and not just on its way out? Fails if one runs but never gets ready."""
        until = time.monotonic() + T.open
        while app_processes(self.app):
            if self.answers():
                self.sleep(T.settle)
                if app_processes(self.app):
                    return True
            elif time.monotonic() >= until:
                raise Failed("app_not_ready")
            self.sleep(T.poll)
        return False

    # -- The box

    def inspect(self):
        """The box's state, or None when Podman gave no usable answer."""
        r = self.command("inspect", [self.podman, "container", "inspect", self.box], T.query)
        if r.cut:
            raise Failed(self.waiting_for)
        self.last_error = "podman_unresponsive" if r.code is None else "podman_error"
        if r.code != 0:
            if r.code is not None:
                there = self.command("exists", [self.podman, "container", "exists", self.box], T.query)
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
        if not self.in_time(self.ready_by):
            raise Failed(self.waiting_for)
        self.starts += 1
        self.log("start", attempt=self.starts)
        # Only the client is ended at the time limit, and politely first. What it has started stays.
        argv = [self.podman, "start", self.box]
        r = self.command("start", argv, T.start, only=argv[1:])
        self.kept.start = r.child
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
        """What shows that Distrobox finished setting up the box since it started, or None. Never the box's
        log, and never how long the box has been up: neither says that the set-up is done."""
        # At the end of its setup, Distrobox's script goes into a loop around `sleep 15`.
        for child in children(s.pid) if s.pid > 1 else []:
            args = arguments(child)
            if len(args) == 2 and os.path.basename(args[0]) == "sleep" and args[1] == "15":
                return "keepalive"
        try:
            own_init = read(f"{PROC}/{s.pid}/comm").strip() in (b"systemd", b"init")
        except OSError:
            own_init = False
        if own_init:
            r = self.inside("init_system", "systemctl", "is-system-running")
            if r.code is not None and r.out.strip() in ("running", "degraded"):
                return "init_system"
        return None

    def app_problem(self):
        """Why Council can't run in the box as this user, or None. Doesn't run Council."""
        def broken(r):
            """Podman's own trouble, which says nothing about Council."""
            if r.cut:
                raise Failed(self.waiting_for)
            return "podman_unresponsive" if r.code is None else "podman_error" if r.code == 125 else None

        r = self.inside("user", "id", "-u")
        if re.search(r"unable to find user|no matching entries in passwd", r.err):
            return "container_user_missing"
        if r.code != 0:
            return broken(r) or "app_check_failed"
        if r.out.strip() != str(os.getuid()):
            return "container_user_missing"
        r = self.inside("app_file", "test", "-x", self.app)
        if r.code != 0:
            return broken(r) or ("app_missing" if r.code == 1 else "app_check_failed")
        r = self.inside("app_libraries", "ldd", self.app)
        if r.code not in (125, 126, 127, None) and "not found" in r.out + r.err:
            return "app_dependency_missing"
        if r.code != 0:
            return broken(r) or "app_check_failed"
        display = os.environ.get("WAYLAND_DISPLAY")
        if display:
            display = os.path.join(runtime_folder(), display)
            r = self.inside("display", "test", "-S", display)
            if broken(r):
                return broken(r)
            if r.code != 0 and not os.environ.get("DISPLAY"):
                return "display_unavailable"
        return None

    def make_ready(self):
        """Return once the box runs, is set up and can run Council. Starts it if it is stopped."""
        self.starts = 0
        started = False           # by us, for sure
        # A start hit its time limit: never add a second one to it, not even after a Retry while it is there.
        unsure = self.kept.start is not None and not end(self.kept.start, ["start", self.box])
        refused = None            # why the last start failed
        self.waiting_for = "container_start_timeout" if unsure else "container_init_timeout"
        errors, wait = 0, T.poll
        same_problem = (None, 0)

        while True:
            if time.monotonic() >= self.ready_by:
                raise Failed(self.waiting_for)
            s = self.inspect()
            known = (s is not None and s.status in STOPPED | CHANGING | {"running", "paused"}
                     and s.health in HEALTH)
            errors = 0 if known else errors + 1
            if not known:
                if s is not None:
                    self.last_error = "container_state_unknown"
                if errors >= MAX_ERRORS:
                    raise Failed(refused or self.last_error)
                self.waiting_for = self.last_error
            elif s.status == "paused":
                raise Failed("container_paused")
            elif s.status in CHANGING:
                # Whatever the box does in between, a start that failed for good or too often stays failed.
                self.waiting_for = refused or ("container_removing" if s.status == "removing"
                                               else "container_transition_timeout")
            elif s.status in STOPPED:
                if started:
                    raise Failed("container_exited")
                if refused and (refused != "storage_mount_failure" or self.starts >= MAX_STARTS):
                    raise Failed(refused)
                self.waiting_for = refused or "container_start_timeout"
                if not unsure:
                    if refused:
                        self.sleep(min(T.poll * 4 ** self.starts, self.ready_by - time.monotonic()))
                        now = self.inspect()
                        if now is None or now.status not in STOPPED:
                            continue
                    result = self.start()
                    wait = T.poll
                    started, unsure = result is True, result is None
                    if isinstance(result, str):
                        # Something else may have started it at the same moment, so look before giving up.
                        refused = self.waiting_for = result
                    continue
            elif s.health == "unhealthy":
                self.waiting_for = "container_unhealthy"
            elif s.health == "starting":
                self.waiting_for = "container_init_timeout"
            else:
                done = self.setup_done(s)
                if not done:
                    self.waiting_for = "container_init_timeout"
                else:
                    problem = self.app_problem()
                    self.log("ready_check", evidence=done, problem=problem)
                    if problem is None:
                        now = self.inspect()
                        if now and (now.status, now.health, now.pid, now.started) == (s.status, s.health, s.pid,
                                                                                      s.started):
                            return
                        self.waiting_for = "container_transition_timeout"
                    else:
                        self.waiting_for = problem
                        count = same_problem[1] + 1 if same_problem[0] == problem else 1
                        same_problem = (problem, count)
                        # The box is set up, so these don't pass by waiting.
                        if count >= MAX_ERRORS and problem in ("app_missing", "app_dependency_missing",
                                                               "app_check_failed", "container_user_missing"):
                            raise Failed(problem)
            self.sleep(min(wait, self.ready_by - time.monotonic()))
            wait = min(wait * 1.6, T.poll_max)

    # -- Council

    def hand_over(self):
        """Start Council through `distrobox enter`. Returns once Council itself answers, and only then."""
        mark = uuid.uuid4().hex
        env = {**os.environ, "DBX_CONTAINER_MANAGER": "podman", MARK: mark,
               # If the box vanished this instant, distrobox must not make a new one: it asks, and gets no answer.
               "DBX_NON_INTERACTIVE": "0"}
        launch = Launch(0, mark)
        if not self.remember(launch):
            # Then nobody else could know of it, should this launcher end.
            raise Failed("state_unwritable")
        self.kept.launch, self.kept.mark = launch, mark
        self.adopting = True
        adopt(True)
        try:
            if not self.in_time(self.ready_by):
                raise Failed("handoff_timeout")
            # Council's own output goes where the menu entry's always went.
            helper = subprocess.Popen([self.distrobox, "enter", self.box, "--", self.app], env=env,
                                      stdin=subprocess.DEVNULL, start_new_session=True)
        except (OSError, Failed, Cancelled) as e:
            self.adopting = False
            adopt(False)
            self.settled()
            raise Failed("launch_failed") if isinstance(e, OSError) else e
        launch.pid = helper.pid
        launch.known[helper.pid] = (status(helper.pid) or (0,) * 4)[3]
        self.remember(launch)
        self.log("launch")
        try:
            self.see_process(helper, launch)
            self.log("handed_over")
            self.see_open(helper)
        except BaseException:
            helper.poll()
            if app_processes(self.app):
                if not launch.seen:
                    launch.seen = True
                    self.remember(launch)
                self.kept.helper = helper  # Council is there, so nothing here may end anything any more.
            else:
                self.give_up(launch)
            raise
        finally:
            self.adopting = False
            adopt(False)
        # The note stays: should this launcher be killed, the next one ends a helper that outlives Council.
        self.log("opened")
        return helper

    def back_again(self):
        """Council restarts itself after an update. The new one may take a moment to show."""
        until = time.monotonic() + T.late
        while time.monotonic() < until:
            self.sleep(0.1)
            if app_processes(self.app):
                return True
        return False

    def see_process(self, helper, launch):
        until = time.monotonic() + T.launch
        since, was_there = None, False
        while True:
            now = time.monotonic()
            if app_processes(self.app):
                since, was_there = since or now, True
                if not launch.seen:
                    launch.seen = True
                    self.remember(launch)
                if now - since >= T.stable:
                    return
            else:
                since = None
                code = helper.poll()
                # The helper can end while what it started goes on. If it says that all went well, Council may
                # also be on its way where this can't see it, so then only the time limit decides.
                left = any(self.under_way(launch))
                if code is not None and not left and (code or was_there) and not self.back_again():
                    self.log("helper_ended", exit_code=code)
                    raise Failed("app_exited_early" if was_there else "launch_failed")
                if now >= until:
                    self.log("launch_timed_out")
                    # Council may have started at the last moment. Then it counts.
                    self.give_up(launch)
                    if not app_processes(self.app):
                        raise Failed("app_exited_early" if was_there else "handoff_timeout")
            self.sleep(0.1)

    def see_open(self, helper):
        until = time.monotonic() + T.open
        while not self.answers():
            if not app_processes(self.app) and not self.back_again():
                self.log("closed", exit_code=helper.poll())
                raise Failed("app_exited_early")
            if time.monotonic() >= until:
                raise Failed("app_not_ready")
            self.sleep(T.poll)

    def run(self):
        self.waiting_for = "container_init_timeout"
        if os.path.exists(CONTAINER_MARK):
            raise Failed("not_on_host")
        if not (os.environ.get("WAYLAND_DISPLAY") or os.environ.get("DISPLAY")):
            raise Failed("no_graphical_session")
        self.socket = os.path.join(runtime_folder(), "council", "mcp.sock")
        try:
            locked = self.take_lock()
        except Failed:
            # Nothing is launched without the lock, but a Council that is open can be found without it.
            if self.already_open():
                return "already_open", None
            raise
        if not locked:
            return ("already_open" if self.answers() else "already_opening"), None
        try:
            if self.already_open():
                launch = self.earlier()
                if launch is not None and not launch.seen:
                    launch.seen = True  # Whatever was open about that launch, this is its Council.
                    self.remember(launch)
                return "already_open", None
            if self.settle_earlier():
                return "already_open", None
            entry = account(min(T.account, self.ready_by - time.monotonic()))
            self.log("account", result="failed" if entry is None else "found")
            if entry is None:
                raise Failed("account_lookup_failed")
            self.user, self.home = entry.pw_name, entry.pw_dir
            self.podman = find("podman", self.home)
            self.distrobox = find("distrobox", self.home)
            for name, path in (("podman", self.podman), ("distrobox", self.distrobox)):
                if path is None:
                    raise Failed(name + "_missing")
            self.make_ready()
            # A Council that was restarting, or was opened another way, may have come up meanwhile.
            if self.already_open():
                return "already_open", None
            return "opened", self.hand_over()
        finally:
            self.drop_lock()


def find(name, home):
    """A program on PATH, or where the Distrobox installers put it: a menu entry's PATH can be short."""
    home = os.environ.get("HOME") or home
    return shutil.which(name) or shutil.which(name, path=f"{home}/.local/bin:/usr/local/bin:/usr/bin")


# ---- What the user sees ---------------------------------------------------------------------------


def notify(text):
    """A passing message. Nice to have, so nothing depends on it and it can't hold anything up."""
    say(text)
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


def show(argv):
    """Show a window and wait for the person. Returns its exit code, or None if it can't be started. What it
    prints goes nowhere: this program's own output can be a journal that takes no more, and would block it."""
    try:
        child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL, start_new_session=True)
    except OSError:
        return None
    code = None
    try:
        code = child.wait()
        return code
    finally:
        if code is None:
            end(child)


def report(reason, log):
    """Tell the user why Council didn't open. True if they chose Retry."""
    log.flush()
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
    say(f"{reason}: {text}")
    for argv in (["kdialog", "--title", "Council", "--error", text],
                 ["zenity", "--error", "--no-markup", "--title=Council", f"--text={text}"],
                 ["xmessage", "-center", text],
                 ["notify-send", "-a", "Council", "-u", "critical", "Council didn't open", text]):
        path = shutil.which(argv[0])
        if path is None:
            continue
        begin = time.monotonic()
        code = show([path, *argv[1:]])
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

    def work(done):
        try:
            box["result"] = attempt.run()
        except (Failed, Cancelled) as e:
            box["error"] = e
        except Exception as e:  # noqa: BLE001 - the user has to see something
            attempt.log("error", kind=re.sub(r"[^a-z]", "", type(e).__name__.lower()))
            box["error"] = Failed("launcher_error")
        finally:
            done.set()

    before = attempt.kept.done
    # Still stuck since the last try, with the lock? Nothing can be tried beside it.
    if before is not None and not before.wait(T.term):
        raise Failed("launcher_stalled")
    attempt.kept.done = done = threading.Event()
    threading.Thread(target=work, args=(done,), daemon=True).start()
    try:
        # Not the thread's own join: before Python 3.13, a signal during it makes the thread count as ended.
        in_time = done.wait(attempt.ready_by - time.monotonic() + 2 * T.open + T.launch + T.stable + T.late + T.stall)
    except BaseException:
        attempt.cancel.set()
        done.wait(2 * (T.term + T.kill) + T.late + T.write)
        raise
    if not in_time:
        attempt.cancel.set()
        raise Failed("launcher_stalled")
    if "error" in box:
        raise box["error"]
    return box["result"]


def stay(helper, app):
    """Wait for the end of Council, and then of its helper. One that hangs on without Council is ended. A
    Council that restarts itself for an update is still Council."""
    council, gone = None, None
    while helper.poll() is None:
        reap(helper)
        if council is None or (status(council[0]) or (0,) * 4)[3] != council[1]:
            pid = next(iter(app_processes(app)), None)
            council = pid and (pid, (status(pid) or (0,) * 4)[3])
            gone = None if council else gone or time.monotonic()
            if gone and time.monotonic() - gone >= T.linger:
                break
        time.sleep(T.watch)
    code = helper.poll()
    if not app_processes(app):
        end(helper)
    return code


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
    # Once is enough. A second signal, as at logout, must not cut the cleaning up short.
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, signal.SIG_IGN)
    raise SystemExit(128 + signum)


def main(argv=None):
    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
        signal.signal(sig, stop)
    begin = time.monotonic()

    def prepare(log):
        return Log(state_folder()) if log.path is None else log

    def prepared(log):
        """In a thread, in case the disk or the account database doesn't answer."""
        return within(T.account + T.query, lambda: prepare(log), log)

    log = prepared(Log(None))
    try:
        args = parse(argv)
    except ValueError as e:
        say(str(e))
        log("result", result="failed", reason="invalid_arguments")
        report("invalid_arguments", log)
        log.flush()
        return 2
    kept = keep()
    tries = 0
    while True:
        tries += 1
        log("begin", attempt=tries)
        code, helper = 0, None
        attempt = Attempt(args.box, args.app, log, kept, begin)
        try:
            result, helper = supervise(attempt)
        except Failed as e:
            log("result", result="failed", reason=e.reason, attempt=tries)
            if report(e.reason, log):
                begin = time.monotonic()
                log = prepared(log)
                continue
            code = 1
            if kept.lock is not None:
                attempt.guard()
        else:
            log("result", result=result, attempt=tries)
            if result == "already_open" and kept.helper is None:
                notify("Council is already open, or still closing.")
            elif result == "already_opening":
                notify("Council is already opening, or an earlier attempt hasn't come to an end yet.")
        helper = helper or kept.helper
        if helper is not None:
            # Stay as long as Council does, as `distrobox enter` did: the desktop may end what is left of a
            # menu entry when its first process ends.
            log("ended", exit_code=stay(helper, args.app))
            attempt.finish()
        log.flush()
        return code


if __name__ == "__main__":
    sys.exit(main())
