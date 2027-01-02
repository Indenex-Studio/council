"""The bounded launcher (docs/startup-launcher.md) against stand-in Podman, Distrobox and Council programs.

Everything runs in a temporary folder with a PATH that holds only the stand-ins: no container, desktop,
journal or account is touched. The launcher runs as a real process.

No test may depend on how fast the computer is. So a limit is either far longer than anything here takes, and the test
moves the launcher's clock past it once what has to come before has been seen (`after` and pass_time()). Or it is short,
and then nothing has to happen before it ends.
"""

import importlib.util
import json
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

LAUNCHER = Path(__file__).resolve().parents[1] / "council-launcher.py"
spec = importlib.util.spec_from_file_location("council_launcher", LAUNCHER)
launcher = importlib.util.module_from_spec(spec)
sys.dont_write_bytecode = True
spec.loader.exec_module(launcher)

SECRET = "sk-secret-0123456789"
HICCUP = ('Error: unable to start container "abc": creating temporary passwd file for container abc: open '
          f"/home/{SECRET}/.local/share/containers/storage/overlay/0a1b2c/merged/etc/passwd: no such file or directory")

# Every stand-in is a file that is run with an argument list. No shell, and no program text in an argument.

# Runs the real launcher file with short limits. The launcher itself has no switch for this.
DRIVER = """
import errno, importlib.util, json, os, pwd, sys, time, types
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("council_launcher", sys.argv[1])
m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)
m.__file__ = sys.argv[2]
m.CONTAINER_MARK = sys.argv[2] + ".inside"
limits = json.loads(sys.argv[3])

# The launcher's clock: the real one, and what the test has added to it since.
added = limits.pop("clock")
def monotonic():
    with open(added) as f: return time.monotonic() + float(f.read())
m.time = types.SimpleNamespace(**{**vars(time), "monotonic": monotonic})

# Faults of the computer itself, only in this process.
writes = limits.pop("writes", None)   # how many writes to the lock file work before the disk is full
account = limits.pop("lookup", None) # "slow", "missing", or either with "once"
if writes is not None:
    real, left = os.pwrite, [writes]
    def pwrite(*args):
        left[0] -= 1
        if left[0] < 0:
            raise OSError(errno.ENOSPC, "full")
        return real(*args)
    os.pwrite = pwrite
if account:
    faults = [account]
    def getpwuid(uid):
        kind = faults[0]
        if "once" in kind: faults[0] = ""
        if "slow" in kind: time.sleep(600)
        if "missing" in kind: raise KeyError(uid)
        return pwd.getpwuid(uid)
    m.pwd = types.SimpleNamespace(getpwuid=getpwuid)
vars(m.T).update(limits)
sys.exit(m.main(sys.argv[4:]))
"""
# LONG never runs out by itself. The short ones always run out, or only say how often to look.
LONG = 1000
FAST = dict(ready=LONG, launch=LONG, open=LONG, query=LONG, start=LONG, stall=LONG, account=20, kill=20, write=20,
            stable=0.3, late=0.6, poll=0.05, poll_max=0.2, settle=0.2, term=0.5, watch=0.1, linger=1)
PATIENCE = 240  # how long a test waits before it calls something stuck. Stand-ins that hang do so for longer.

# The box's main process: resting in Distrobox's loop, or under the name of an init system of its own.
BOX = """
import subprocess, sys, time
if sys.argv[1] == "init":
    open("/proc/self/comm", "w").write("systemd")
    time.sleep(600)
while True:
    subprocess.run(["sleep", "15"])
"""

COMMON = """#!{python}
import json, os, signal, subprocess, sys, time
root = {root!r}
app = {app!r}
def plan():
    return json.load(open(root + "/plan.json"))
def save(**new):
    p = plan(); p.update(new)
    tmp = root + "/plan." + str(os.getpid())
    json.dump(p, open(tmp, "w")); os.replace(tmp, root + "/plan.json")
def called(name):
    with open(root + "/calls", "a") as f: f.write(json.dumps([name] + sys.argv[1:]) + "\\n")
def hang():
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    time.sleep(600)
"""

PODMAN = COMMON + """
called("podman")
args, p = sys.argv[1:], plan()
if args[:2] == ["container", "exists"]:
    sys.exit(0 if p["there"] else 1)
if args[:2] == ["container", "inspect"]:
    if p["inspect"] == "hang": hang()
    if p["inspect"] == "error" or not p["there"]:
        print("Error: " + p["secret"], file=sys.stderr); sys.exit(125)
    if p["inspect"] == "slow": time.sleep(0.4)
    states = p["states"]
    if len(states) > 1: save(states=states[1:])
    status, _, health = states[0].partition("/")
    print(json.dumps([{{"State": {{"Status": status, "Pid": p["pid"] if status == "running" else 0,
        "StartedAt": p["started"], "ExitCode": 0, "Health": {{"Status": health}}}},
        "Config": {{"Env": ["TOKEN=" + p["secret"]]}}}}]))
    sys.exit(0)
if args[0] == "start":
    todo = p["start"]
    if len(todo) > 1: save(start=todo[1:])
    if todo[0] == "ok": save(states=p["after_start"]); sys.exit(0)
    if todo[0] == "hang": hang()
    if todo[0] == "hang_with_child": os.fork(); hang()  # as Podman does without root: it runs itself once more
    if todo[0] == "hang_but_works": save(states=["running"]); hang()
    if todo[0] == "someone_else": save(states=["running"]); sys.exit(125)
    save(states=p["after_failure"])
    print(todo[0], file=sys.stderr); sys.exit(125)
if args[0] == "exec":
    assert args[1:5] == ["--user", p["user"], "--env", "LC_ALL=C"], args
    what = args[6]
    if p["exec"] == "hang": hang()
    if p["exec"] == "broken": sys.exit(125)
    if p["exec"] == "no_user": print("Error: unable to find user", file=sys.stderr); sys.exit(125)
    if what == "id": print(p["uid"]); sys.exit(p["id_code"])
    if what == "test": sys.exit(p["app_test"] if args[7] == "-x" else p["display_test"])
    if what == "ldd": print(p["ldd"]); sys.exit(p["ldd_code"])
    if what == "systemctl": print(p["systemctl"]); sys.exit(0)
sys.exit("unexpected " + repr(args))
"""

# What `distrobox enter` ends up as: a process that stays until the app ends, with the app beside it.
DISTROBOX = COMMON + """
called("distrobox")
assert sys.argv[1:] == ["enter", "claude", "--", app], sys.argv
json.dump(dict(os.environ), open(root + "/env.json", "w"))
print({secret!r}, file=sys.stderr)
p = plan()
if p["enter"] == "hang": time.sleep(600)
if p["enter"] == "stubborn":  # ends when told to, but what it started doesn't
    if os.fork() == 0: hang()
    time.sleep(600)
if p["enter"] in ("lost", "stuck"):  # the start goes on in the box without its client, or beside one that hangs
    subprocess.Popen([sys.executable, root + "/inside.py", app], start_new_session=True)
    if p["enter"] == "lost": sys.exit(125)
    time.sleep(600)
if p["enter"] == "refuse": sys.exit(126)
if p["enter"] == "slow": time.sleep(1)
if p["enter"].startswith("wrapped"):
    # Something else starts Council later. It names Council nowhere, and may drop the environment and its parent.
    if os.fork() == 0:
        os.setsid()
        if os.fork(): os._exit(0)
        keep = {{}} if "bare" in p["enter"] else os.environ
        os.execve(sys.executable, [sys.executable, root + "/wrapper.py"],
                  {{**keep, "XDG_RUNTIME_DIR": os.environ["XDG_RUNTIME_DIR"]}})
    os.wait()
    if "hang" in p["enter"]: time.sleep(600)
    sys.exit(0 if "fine" in p["enter"] else 125)
code = subprocess.Popen([app, root + "/app.py"], executable=sys.executable, start_new_session=True).wait()
if p["enter"] == "outlives": hang()
sys.exit(code)
"""

WRAPPER = """
import os, subprocess, sys, time
while not os.path.exists({root!r} + "/go"): time.sleep(0.02)
subprocess.run([{app!r}, {root!r} + "/app.py"], executable=sys.executable)
"""

# In the box, on its way to becoming Council.
INSIDE = """
import os, sys, time
while not os.path.exists({root!r} + "/go"): time.sleep(0.02)
os.execv(sys.executable, [sys.argv[1], {root!r} + "/app.py"])
"""

APP = """
import json, os, socket, time
root = {root!r}
p = json.load(open(root + "/plan.json"))
with open(root + "/apps", "a") as f: f.write(str(os.getpid()) + "\\n")
if p["app"] == "crash": time.sleep(0.25); raise SystemExit(1)
if p["app"] == "no_socket": time.sleep(600)
while p["app"] == "late_socket" and not os.path.exists(root + "/go"): time.sleep(0.05)
if p.get("leave"):
    import subprocess
    subprocess.Popen([os.readlink("/proc/self/exe"), root + "/rest.py", "61"], start_new_session=True)
path = os.environ["XDG_RUNTIME_DIR"] + "/council/mcp.sock"
os.makedirs(os.path.dirname(path), exist_ok=True)
if os.path.exists(path): os.unlink(path)
s = socket.socket(socket.AF_UNIX); s.bind(path); s.listen()
until = time.time() + 600
while time.time() < until and not os.path.exists(root + "/quit"): time.sleep(0.05)
"""

DIALOG = COMMON + """
called("dialog")
a = sys.argv[1:]
assert a[0] == "--diagnostics" and os.path.isfile(a[1]) and a[2] == "--reason" and len(a) == 4, a
p = plan()
if p["dialog"] == "broken": sys.exit(1)
if p["dialog"] == "noisy":
    for fd in (1, 2): os.write(fd, b"x" * 100000)
    sys.exit(1)
if p["dialog"] == "wait":
    while not os.path.exists(root + "/answer"): time.sleep(0.05)
if p["retries"] > 0:
    p["on_retry"]["retries"] = p["retries"] - 1
    save(**p["on_retry"]); sys.exit(10)
sys.exit(0)
"""


def ignores_sigterm(pid):
    """A stand-in that has come to hang()."""
    try:
        found = re.search(r"^SigIgn:\s*(\w+)", Path(f"/proc/{pid}/status").read_text(), re.M)
    except OSError:
        return False
    return bool(found and int(found[1], 16) >> (signal.SIGTERM - 1) & 1)


class Fixture(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.app = str(self.root / "app" / "council")
        for d in ("bin", "app", "run", "state", "installed"):
            (self.root / d).mkdir()
        Path(self.app).write_text("the real one is a program\n")
        fields = dict(python=sys.executable, root=str(self.root), app=self.app, secret=SECRET)
        for name, text in (("app.py", APP), ("inside.py", INSIDE), ("wrapper.py", WRAPPER)):
            (self.root / name).write_text(text.format(**fields))
        (self.root / "driver.py").write_text(DRIVER)
        (self.root / "box.py").write_text(BOX)
        (self.root / "rest.py").write_text("import sys, time\ntime.sleep(float(sys.argv[1]))\n")
        self.program("bin/podman", PODMAN.format(**fields))
        self.program("bin/distrobox", DISTROBOX.format(**fields))
        self.program("installed/council-startup-dialog.py", DIALOG.format(**fields))
        self.children = []
        self.box = box = self.start_box("rest")
        self.addCleanup(self.end_everything)
        self.plan(there=True, states=["running"], after_start=["running"], start=["ok"], pid=box.pid,
                  started="2020-12-27T10:00:00.123456789+01:00", after_failure=["exited"], inspect="ok", exec="ok",
                  user=launcher.pwd.getpwuid(os.getuid()).pw_name, uid=os.getuid(), app_test=0, display_test=0,
                  ldd="libc.so.6 => /lib/libc.so.6", ldd_code=0, id_code=0, systemctl="running", enter="ok", app="ok",
                  dialog="ok", retries=0, on_retry={}, secret=SECRET)

    def start_box(self, kind):
        return subprocess.Popen([sys.executable, str(self.root / "box.py"), kind], start_new_session=True)

    def program(self, name, text):
        path = self.root / name
        path.write_text(text)
        path.chmod(0o755)

    def end_everything(self):
        for pid in self.apps():
            self.kill(pid)
        for child in [self.box, *self.children]:
            self.kill(child.pid, group=True)
            child.wait()
        # Whatever a failed test left: only processes that name this test's own folder.
        for pid in launcher.processes():
            if pid != os.getpid() and any(str(self.root) in a for a in launcher.arguments(pid)):
                self.kill(pid)

    @staticmethod
    def kill(pid, group=False):
        try:
            (os.killpg if group else os.kill)(pid, signal.SIGKILL)
        except OSError:
            pass

    def plan(self, **new):
        path = self.root / "plan.json"
        old = json.loads(path.read_text()) if path.exists() else {}
        path.with_suffix(".new").write_text(json.dumps({**old, **new}))
        path.with_suffix(".new").replace(path)

    def launch(self, *args, env=None, stdout=None, stderr=None, **limits):
        e = {"PATH": str(self.root / "bin"), "HOME": str(self.root), "XDG_STATE_HOME": str(self.root / "state"),
             "XDG_RUNTIME_DIR": str(self.root / "run"), "WAYLAND_DISPLAY": "wayland-0", "DISPLAY": ":0",
             "XDG_CURRENT_DESKTOP": "KDE", "SECRET_TOKEN": SECRET, **(env or {})}
        out = open(self.root / "stderr", "ab")
        self.addCleanup(out.close)
        clock = self.root / f"clock-{len(self.children)}"
        clock.write_text("0")
        child = subprocess.Popen(
            [sys.executable, str(self.root / "driver.py"), str(LAUNCHER), str(self.root / "installed/council-launcher.py"),
             json.dumps({**FAST, **limits, "clock": str(clock)}), *(args or ("--box", "claude", "--app", self.app))],
            env={k: v for k, v in e.items() if v is not None}, stdin=subprocess.DEVNULL, stdout=stdout or out,
            stderr=stderr or out, start_new_session=True)
        self.children.append(child)
        child.clock = clock
        return child

    @staticmethod
    def pass_time(child, seconds=LONG + 1):
        """Move this launcher's clock on. A limit that has begun is over after it, one that begins later isn't."""
        child.clock.with_suffix(".new").write_text(str(float(child.clock.read_text()) + seconds))
        child.clock.with_suffix(".new").replace(child.clock)

    def new(self, stage, **fields):
        """Has this been logged since now?"""
        def found():
            return [e for e in self.reached(stage)() if fields.items() <= e.items()]
        before = found()  # not their number: old logs are cleared away
        return lambda: [e for e in found() if e not in before]

    def called(self, name, *start, times=1):
        """Has this stand-in been started so many times since now?"""
        before = len(self.calls(name, *start))
        return lambda: len(self.calls(name, *start)) >= before + times

    def in_the_box(self, name):
        """Is this stand-in on its way to Council, with Distrobox's own process gone or hanging?"""
        return lambda: [pid for pid in self.left_over() if str(self.root / name) in launcher.arguments(pid)]

    def wait_for(self, what, seconds=PATIENCE):
        until = time.time() + seconds
        while time.time() < until:
            if found := what():
                return found
            time.sleep(0.02)
        self.fail(f"didn't happen in {seconds} s; log: {self.stages()}")

    def lines(self, name):
        path = self.root / name
        return path.read_text().splitlines() if path.exists() else []

    def calls(self, name, *start):
        return [c for c in map(json.loads, self.lines("calls")) if c[0] == name and c[1:1 + len(start)] == list(start)]

    def apps(self):
        return [int(pid) for pid in self.lines("apps")]

    def logs(self):
        return sorted((self.root / "state/council/startup").glob("startup-*.log"))

    def entries(self):
        # By time: two launches in one second have file names in any order.
        found = [json.loads(line) for path in self.logs() for line in path.read_text().splitlines()]
        return sorted(found, key=lambda e: e["time"])

    def stages(self):
        return [e["stage"] for e in self.entries()]

    def reached(self, stage):
        return lambda: [e for e in self.entries() if e["stage"] == stage]

    def quit_app(self, child):
        (self.root / "quit").touch()
        self.assertEqual(child.wait(PATIENCE), 0)

    def opens(self, **limits):
        child = self.launch(**limits)
        self.wait_for(self.reached("opened"))
        self.assertIsNone(child.poll())
        self.assertEqual(len(self.apps()), 1)
        return child

    def fails(self, reason, *args, code=1, after=(), **limits):
        """It ends and reports this reason: by itself, or once its time is up after the last of these was seen."""
        child = self.launch(*args, **limits)
        for seen in after:
            self.wait_for(seen)
            self.assertIsNone(child.poll())  # not before its time
            self.pass_time(child)
        self.assertEqual(child.wait(PATIENCE), code)
        self.assertEqual(self.entries()[-1]["stage"], "dialog")
        self.assertEqual(self.reached("result")()[-1]["reason"], reason)
        self.assertEqual(self.calls("dialog")[-1][3:], ["--reason", reason])
        self.never_touched_the_box()
        self.assertEqual(self.left_over(), [])

    def left_over(self):
        """Stand-ins for Podman and Distrobox that still run, and anything on its way to Council."""
        names = [str(self.root / n) for n in ("bin/podman", "bin/distrobox", "inside.py", "wrapper.py")]
        return [pid for pid in launcher.processes() if set(names) & set(launcher.arguments(pid))]

    def never_touched_the_box(self):
        for call in self.calls("podman"):
            self.assertIn(call[1], ("container", "start", "exec"))
            self.assertIn(call[2] if call[1] == "container" else "inspect", ("inspect", "exists"))
        self.assertIsNone(self.box.poll())


class Opening(Fixture):
    def test_running_box_opens_council_and_the_launcher_stays_until_it_closes(self):
        child = self.opens()
        self.assertEqual(self.calls("podman", "start"), [])
        self.assertEqual([e["evidence"] for e in self.reached("ready_check")()], ["keepalive"])
        env = json.loads((self.root / "env.json").read_text())
        self.assertEqual((env["WAYLAND_DISPLAY"], env["DISPLAY"], env["XDG_CURRENT_DESKTOP"]), ("wayland-0", ":0", "KDE"))
        self.assertNotIn("LC_ALL", env)
        self.assertEqual((env["DBX_CONTAINER_MANAGER"], env["DBX_NON_INTERACTIVE"]), ("podman", "0"))
        self.quit_app(child)
        self.assertEqual(self.entries()[-1]["stage"], "ended")
        self.never_touched_the_box()

    def test_stopped_box_is_started_by_podman_and_its_log_is_never_read(self):
        self.plan(states=["exited"])
        self.quit_app(self.opens())
        self.assertEqual(len(self.calls("podman", "start")), 1)
        self.assertEqual(self.calls("podman", "logs"), [])
        self.never_touched_the_box()

    def test_the_known_storage_failure_is_retried_and_passes(self):
        self.plan(states=["exited"], start=[HICCUP, HICCUP, "ok"])
        self.quit_app(self.opens())
        self.assertEqual(len(self.calls("podman", "start")), 3)

    def test_a_box_that_is_restarting_is_waited_for(self):
        self.plan(states=["stopping", "restarting", "running"])
        self.quit_app(self.opens())
        self.assertEqual(self.calls("podman", "start"), [])

    def test_a_start_that_hangs_after_working_counts_and_is_not_repeated(self):
        self.plan(states=["exited"], start=["hang_but_works"])
        child = self.launch(start=LONG / 2, ready=LONG * 10)
        self.wait_for(lambda: [p for p in self.left_over() if ignores_sigterm(p)])
        self.pass_time(child)
        self.wait_for(self.reached("opened"))
        self.assertEqual(len(self.apps()), 1)
        self.quit_app(child)
        self.assertEqual(len(self.calls("podman", "start")), 1)

    def test_a_start_lost_to_someone_else_counts(self):
        self.plan(states=["exited"], start=["someone_else"])
        self.quit_app(self.opens())

    def test_box_that_changes_during_the_checks_is_checked_again(self):
        self.plan(states=["running", "stopping", "running"])
        self.quit_app(self.opens())
        self.assertEqual(len(self.reached("ready_check")()), 2)

    def test_box_with_its_own_init_system(self):
        self.kill(self.box.pid, group=True)
        self.box.wait()
        self.box = self.start_box("init")
        self.wait_for(lambda: Path(f"/proc/{self.box.pid}/comm").read_text() == "systemd\n")
        self.plan(pid=self.box.pid)
        self.quit_app(self.opens())
        self.assertEqual(self.reached("ready_check")()[0]["evidence"], "init_system")
        self.plan(systemctl="starting")
        self.fails("container_init_timeout", after=[self.new("init_system")])

    def test_council_that_never_answers_is_not_called_open_and_is_left_alone(self):
        self.plan(app="no_socket")
        child = self.launch()
        self.wait_for(self.reached("handed_over"))
        self.pass_time(child)
        self.wait_for(self.reached("dialog"))
        self.assertEqual(self.reached("result")()[0]["reason"], "app_not_ready")
        self.assertNotIn("opened", self.stages())
        time.sleep(0.5)
        self.assertEqual(launcher.app_processes(self.app), self.apps())
        self.assertIsNone(child.poll())  # The desktop may end what is left of an entry once this one ends.
        self.kill(self.apps()[0])
        self.assertEqual(child.wait(PATIENCE), 1)

    def test_retry_with_a_council_that_is_not_ready_yet_waits_for_that_one(self):
        self.plan(app="late_socket", retries=1)
        child = self.launch()
        self.wait_for(self.reached("handed_over"))
        self.pass_time(child)
        self.wait_for(lambda: self.calls("dialog"))
        (self.root / "go").touch()
        self.wait_for(lambda: [e for e in self.entries() if e.get("result") == "already_open"])
        self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))
        self.assertIsNone(child.poll())
        self.quit_app(child)

    def test_a_socket_of_another_program_does_not_count(self):
        (self.root / "run/council").mkdir()
        with socket.socket(socket.AF_UNIX) as old:
            old.bind(str(self.root / "run/council/mcp.sock"))
            old.listen()
            self.plan(app="no_socket")
            child = self.launch()
            self.wait_for(self.reached("handed_over"))
            self.pass_time(child)
            self.wait_for(self.reached("dialog"))
        self.assertNotIn("opened", self.stages())


class Refusing(Fixture):
    def test_the_storage_failure_that_stays_ends_after_three_starts(self):
        self.plan(states=["exited"], start=[HICCUP])
        self.fails("storage_mount_failure")
        self.assertEqual(len(self.calls("podman", "start")), 3)

    def test_other_start_failures_with_the_same_code_are_not_retried(self):
        for error, reason in (
            ("Error: statfs /home/x/project: no such file or directory", "dependency_missing"),
            ("Error: creating temporary passwd file for container abc: no space left on device", "container_start_failed"),
            ("Error: something new", "container_start_failed"),
        ):
            with self.subTest(error):
                (self.root / "calls").unlink(missing_ok=True)
                self.plan(states=["exited"], start=[error])
                self.fails(reason)
                self.assertEqual(len(self.calls("podman", "start")), 1)

    def test_a_start_that_hangs_ends_in_time_without_a_second_one(self):
        for how in ("hang", "hang_with_child"):
            with self.subTest(how):
                (self.root / "calls").unlink(missing_ok=True)
                self.plan(states=["exited"], start=[how])
                # First the start's own limit, then the one for everything.
                self.fails("container_start_timeout", after=[self.called("podman", "start"), self.new("start", timed_out=True)], start=LONG / 2)
                self.assertEqual(len(self.calls("podman", "start")), 1)

    def test_changing_states_in_between_do_not_allow_more_starts(self):
        changes = ["stopping", "restarting", "exited", "stopping", "exited"]
        for error, reason, starts in ((HICCUP, "storage_mount_failure", 3), ("Error: new", "container_start_failed", 1)):
            with self.subTest(reason):
                (self.root / "calls").unlink(missing_ok=True)
                self.plan(states=["exited"], start=[error], after_failure=changes)
                self.fails(reason)
                self.assertEqual(len(self.calls("podman", "start")), starts)
        # Not even a box that runs for a moment in between.
        (self.root / "calls").unlink()
        self.plan(states=["exited"], after_failure=["running/starting", "exited"])
        self.fails("container_start_failed")
        self.assertEqual(len(self.calls("podman", "start")), 1)

    def test_a_box_that_turns_unhealthy_during_the_checks_is_refused(self):
        self.plan(states=["running", "running/unhealthy"])
        # The fourth question comes after the third one's answer was taken in: that one decides.
        self.fails("container_unhealthy", after=[self.called("podman", "container", "inspect", times=4)])
        self.assertEqual(self.calls("distrobox"), [])

    def test_the_time_limit_does_not_hide_the_reason(self):
        # It runs out during a later question to Podman, which then has no answer.
        self.plan(states=["running/unhealthy"])
        seen = self.new("container", health="unhealthy")

        def asked_again():
            if not seen():
                return False
            self.plan(inspect="hang")
            return [p for p in self.left_over() if "inspect" in launcher.arguments(p) and ignores_sigterm(p)]
        self.fails("container_unhealthy", after=[asked_again])

    def refused(self, cases):
        """Each of these: what differs, the reason, and for one that could still pass, what was seen before the time was up."""
        for change, reason, *seen in cases:
            with self.subTest(change):
                before = json.loads((self.root / "plan.json").read_text())
                self.plan(**change)
                self.fails(reason, after=[self.new(stage, **fields) for stage, fields in seen])
                self.plan(**before)
        self.assertEqual(self.calls("distrobox"), [])

    def test_states(self):
        self.refused((
            (dict(there=False), "container_missing"),
            (dict(states=["paused"]), "container_paused"),
            (dict(states=["removing"]), "container_removing", ("container", dict(state="removing"))),
            (dict(states=["stopping"]), "container_transition_timeout", ("container", dict(state="stopping"))),
            (dict(states=["exited"], after_start=["exited"]), "container_exited"),
            (dict(states=["surprise"]), "container_state_unknown"),
            (dict(states=["running/unhealthy"]), "container_unhealthy", ("container", dict(health="unhealthy"))),
            (dict(states=["running/odd"]), "container_state_unknown"),
            (dict(inspect="error"), "podman_error"),
        ))

    def test_running_is_not_enough(self):
        self.refused((
            (dict(app_test=1), "app_missing"),
            (dict(ldd="libwebkit.so => not found"), "app_dependency_missing"),
            (dict(uid=12345), "container_user_missing"),
            (dict(exec="no_user"), "container_user_missing"),
            (dict(id_code=1), "app_check_failed"),
            (dict(exec="broken"), "podman_error", ("ready_check", dict(problem="podman_error"))),
            (dict(app_test=126), "app_check_failed"),
            (dict(ldd="", ldd_code=1), "app_check_failed"),
            (dict(ldd="", ldd_code=127), "app_check_failed"),
            # Setup not finished, however long ago the box started: its process isn't resting in the loop.
            (dict(pid=os.getpid()), "container_init_timeout", ("container", dict(state="running"))),
        ))

    def test_podman_that_hangs_is_ended_each_time_and_reported(self):
        # A question's own limit, half of the one for everything, which begins anew with each question.
        self.plan(inspect="hang")
        child = self.launch(query=LONG / 2, ready=LONG * 10)
        for n in (1, 2, 3):  # the third is the last
            self.wait_for(lambda: len(self.calls("podman", "container", "inspect")) == n)
            self.assertIsNone(child.poll())
            self.pass_time(child)
        self.assertEqual(child.wait(PATIENCE), 1)
        self.assertEqual(self.reached("result")()[-1]["reason"], "podman_unresponsive")
        self.assertEqual(self.left_over(), [])
        self.plan(inspect="ok", exec="hang")
        self.fails("podman_unresponsive", after=[self.called("podman", "exec"), self.new("ready_check", problem="podman_unresponsive")], query=LONG / 2, ready=LONG * 1.5)
        self.assertEqual(self.calls("distrobox"), [])

    def test_the_time_limit_is_reached_without_help(self):
        self.plan(pid=os.getpid())
        begin = time.monotonic()
        self.fails("container_init_timeout", ready=2)
        self.assertGreater(time.monotonic() - begin, 2)

    def test_no_way_to_the_desktop(self):
        self.plan(display_test=1)
        self.fails("display_unavailable", after=[self.new("ready_check", problem="display_unavailable")], env={"DISPLAY": None})
        self.fails("no_graphical_session", env={"DISPLAY": None, "WAYLAND_DISPLAY": None})

    def test_missing_programs(self):
        # The launcher also looks in /usr/bin, so this only shows on a computer without them.
        for name in ("distrobox", "podman"):
            if any(os.path.exists(f"{d}/{name}") for d in ("/usr/bin", "/usr/local/bin")):
                self.skipTest(f"{name} is installed here")
            (self.root / "bin" / name).unlink()
            self.fails(name + "_missing")

    def test_wrong_arguments(self):
        for args in ((), ("--box", "claude", "--app", "council"), ("--box", "claude", "--app", "/a/$(x)"),
                     ("--box", "claude", "--app", "/a b"), ("--box", "claude", "--app", "/a/../b"),
                     ("--box", "-x", "--app", self.app), ("--box", "claude", "--app", self.app, "mcp")):
            with self.subTest(args):
                self.fails("invalid_arguments", *(args or ("--box", "claude")), code=2)
        self.assertEqual(self.calls("podman"), [])

    def test_inside_a_box(self):
        (self.root / "installed/council-launcher.py.inside").touch()
        self.fails("not_on_host")

    def test_a_launcher_that_is_stuck_itself_still_reports(self):
        old = dict(vars(launcher.T))
        self.addCleanup(vars(launcher.T).update, old)
        vars(launcher.T).update(ready=0, launch=0, stable=0, open=0, late=0, stall=0.2)
        attempt = launcher.Attempt("claude", self.app, launcher.Log(None))
        stuck = threading.Event()
        self.addCleanup(stuck.set)
        attempt.run = stuck.wait
        with self.assertRaises(launcher.Failed) as e:
            launcher.supervise(attempt)
        self.assertEqual(e.exception.reason, "launcher_stalled")
        # Retry while it is still stuck: nothing starts beside it, and it isn't called "already opening".
        again = launcher.Attempt("claude", self.app, launcher.Log(None), attempt.kept)
        again.run = lambda: self.fail("a second try beside a stuck one")
        vars(launcher.T).update(term=0.1)
        with self.assertRaises(launcher.Failed) as e:
            launcher.supervise(again)
        self.assertEqual(e.exception.reason, "launcher_stalled")


class HandingOver(Fixture):
    def test_enter_that_hangs_is_ended_and_reported(self):
        self.plan(enter="hang")
        self.fails("handoff_timeout", after=[self.called("distrobox")])
        self.assertEqual(self.apps(), [])

    def test_what_a_hanging_enter_started_is_ended_too(self):
        self.plan(enter="stubborn")
        self.fails("handoff_timeout", after=[lambda: [p for p in self.left_over() if ignores_sigterm(p)]])
        self.assertEqual(self.apps(), [])

    def test_a_start_that_goes_on_in_the_box_without_its_client_counts(self):
        self.plan(enter="lost")
        child = self.launch()
        self.wait_for(lambda: self.in_the_box("inside.py")() == self.left_over() != [])  # its client is gone
        time.sleep(1)
        self.assertEqual(self.calls("dialog"), [])
        (self.root / "go").touch()
        self.wait_for(self.reached("opened"))
        self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))
        child.terminate()

    def test_retry_never_adds_a_launch_to_one_that_may_still_open(self):
        self.plan(enter="stuck", retries=2)
        child = self.launch()
        self.wait_for(self.in_the_box("inside.py"))
        self.pass_time(child)
        self.wait_for(self.reached("earlier_launch"))
        self.pass_time(child)
        self.wait_for(lambda: len(self.calls("dialog")) == 2)
        self.assertEqual([e["reason"] for e in self.reached("result")()], ["handoff_uncertain"] * 2)
        self.assertEqual(len(self.calls("distrobox")), 1)
        # The client on this side is gone. What runs in the box isn't touched.
        self.assertEqual([launcher.arguments(p)[1:] for p in self.left_over()], [[str(self.root / "inside.py"), self.app]])
        (self.root / "go").touch()
        self.assertEqual(child.wait(PATIENCE), 0)
        self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))

    def test_a_wrapper_that_opens_council_later_is_still_the_same_launch(self):
        # Found by the mark, by descent when the environment is gone, and with the helper there or not.
        for enter in ("wrapped bare hang", "wrapped bare", "wrapped fine"):
            with self.subTest(enter):
                for name in ("calls", "apps", "go", "quit"):
                    (self.root / name).unlink(missing_ok=True)
                self.plan(enter=enter)
                first = self.launch()
                self.wait_for(self.in_the_box("wrapper.py"))
                self.pass_time(first)
                self.assertEqual(first.wait(PATIENCE), 1)
                self.assertEqual(self.entries()[-2]["reason"], "handoff_uncertain")
                self.assertEqual(len(self.left_over()), 1)
                # A second click while it is under way, and a third that sees it come up.
                self.assertEqual(self.launch(launch=1).wait(PATIENCE), 1)
                self.assertEqual(self.entries()[-2]["reason"], "handoff_uncertain")
                again = self.new("earlier_launch")
                third = self.launch()
                self.wait_for(again)
                (self.root / "go").touch()
                self.assertEqual(third.wait(PATIENCE), 0)
                self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))
                (self.root / "quit").touch()
                self.wait_for(lambda: not self.left_over())

    def test_a_wrapper_that_is_slow_but_in_time_opens_council_once(self):
        self.plan(enter="wrapped bare")
        clicks = [self.launch()]
        self.wait_for(lambda: self.calls("distrobox"))
        clicks.append(self.launch())
        time.sleep(1)
        (self.root / "go").touch()
        self.wait_for(self.reached("opened"))
        self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))
        self.assertEqual(clicks[1].wait(PATIENCE), 0)

    def test_a_helper_that_outlives_council_is_ended(self):
        self.plan(enter="outlives")
        child = self.opens()
        (self.root / "quit").touch()
        self.assertEqual(child.wait(PATIENCE), 0)
        self.assertEqual(self.left_over(), [])

    def test_a_helper_that_outlives_council_and_its_launcher_is_ended_by_the_next(self):
        self.plan(enter="outlives")
        child = self.opens()
        child.kill()
        child.wait()
        (self.root / "quit").touch()
        self.wait_for(lambda: not launcher.app_processes(self.app))
        self.assertEqual(len(self.left_over()), 1)
        (self.root / "quit").unlink()
        self.plan(enter="ok")
        second = self.launch()
        self.wait_for(lambda: len(self.apps()) == 2 and len(self.reached("opened")()) == 2)
        self.assertEqual(len(self.left_over()), 1)
        self.quit_app(second)

    def test_a_council_that_restarts_itself_keeps_its_launcher(self):
        self.plan(enter="outlives")
        child = self.opens(linger=5)
        self.kill(self.apps()[0])
        time.sleep(0.3)
        again = subprocess.Popen([self.app, str(self.root / "rest.py"), "60"], executable=sys.executable)
        self.children.append(again)
        time.sleep(6)
        self.assertIsNone(child.poll())
        self.assertIsNone(again.poll())
        again.kill()
        again.wait()
        self.assertEqual(child.wait(PATIENCE), 0)
        self.assertEqual(self.left_over(), [])

    def test_what_council_leaves_running_does_not_stop_a_new_launch(self):
        # A worker's CLI outlives Council. It carries the mark, but Council was seen.
        self.plan(leave=True)
        self.quit_app(self.opens())
        (self.root / "quit").unlink()
        self.assertEqual(len(self.workers()), 1)
        second = self.launch()
        self.wait_for(lambda: len(self.reached("opened")()) == 2)
        self.quit_app(second)
        self.assertGreaterEqual(len(self.workers()), 1)

    def workers(self):
        return [pid for pid in launcher.processes() if launcher.arguments(pid)[1:] == [str(self.root / "rest.py"), "61"]]

    def test_podmans_own_keepers_are_not_part_of_a_launch(self):
        self.assertTrue(launcher.keeps_box(["/usr/bin/conmon", "-c", "abc", "--exit-command", "podman"]))
        self.assertTrue(launcher.keeps_box(["catatonit", "-P"]))
        self.assertFalse(launcher.keeps_box(["/usr/bin/conmon", "-c", "abc", "--exec-attach"]))
        self.assertFalse(launcher.keeps_box([]))

    def test_a_new_click_never_adds_a_launch_to_one_that_may_still_open(self):
        self.plan(enter="stuck")
        first = self.launch()
        self.wait_for(self.in_the_box("inside.py"))
        self.pass_time(first)
        self.assertEqual(first.wait(PATIENCE), 1)
        second = self.launch()
        self.wait_for(self.reached("earlier_launch"))
        (self.root / "go").touch()
        self.assertEqual(second.wait(PATIENCE), 0)
        self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))

    def test_enter_that_refuses(self):
        self.plan(enter="refuse")
        self.fails("launch_failed")

    def test_council_that_closes_at_once(self):
        self.plan(app="crash")
        self.fails("app_exited_early")

    def test_two_clicks_open_one_council(self):
        self.plan(enter="slow")
        clicks = [self.launch() for _ in range(5)]
        self.wait_for(self.reached("opened"))
        self.wait_for(lambda: sum(c.poll() is not None for c in clicks) == 4)
        self.assertEqual(sorted(c.returncode for c in clicks if c.poll() is not None), [0] * 4)
        self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))

    def test_council_that_is_open_is_left_alone(self):
        self.opens()
        self.assertEqual(self.launch().wait(PATIENCE), 0)
        self.assertEqual(self.entries()[-1]["result"], "already_open")
        self.assertEqual(len(self.calls("distrobox")), 1)
        self.assertEqual(launcher.app_processes(self.app), self.apps())

    def test_council_that_is_open_is_found_after_an_update_replaced_its_file(self):
        self.opens()
        new = self.root / "app/new"
        new.write_text("new version")
        new.replace(self.app)
        self.assertEqual(self.launch().wait(PATIENCE), 0)
        self.assertEqual(len(self.apps()), 1)

    def test_helpers_of_council_are_not_council(self):
        # As main.rs tells them apart: the same program with one of these words first.
        for word in ("mcp", "node", "shortcut"):
            (self.root / word).write_text("import time\ntime.sleep(600)\n")
            child = subprocess.Popen([self.app, word], executable=sys.executable, cwd=self.root, start_new_session=True)
            self.children.append(child)
            self.wait_for(lambda: launcher.arguments(child.pid) == [self.app, word])
        self.assertEqual(launcher.app_processes(self.app), [])
        self.quit_app(self.opens())

    def test_council_that_is_just_closing_does_not_block_a_new_one(self):
        old = subprocess.Popen([self.app, str(self.root / "rest.py"), "1"], executable=sys.executable)
        self.wait_for(lambda: launcher.app_processes(self.app))
        child = self.launch(settle=1.5)
        old.wait()
        self.wait_for(self.reached("opened"))
        self.quit_app(child)

    def test_a_launch_left_by_a_killed_launcher_is_waited_for_not_repeated(self):
        self.plan(enter="slow")
        first = self.launch()
        self.wait_for(self.reached("launch"))
        first.kill()
        first.wait()
        self.assertEqual(self.launch().wait(PATIENCE), 0)
        self.assertEqual(self.entries()[-1]["result"], "already_open")
        self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))

    def test_a_stuck_launch_left_by_a_killed_launcher_is_ended_and_retry_works(self):
        self.plan(enter="hang")
        first = self.launch()
        self.wait_for(lambda: self.calls("distrobox"))
        first.kill()
        first.wait()
        self.plan(retries=1, on_retry={"enter": "ok"})
        child = self.launch()
        self.wait_for(self.reached("earlier_launch"))
        self.pass_time(child)
        self.wait_for(self.reached("opened"))
        self.assertEqual(self.reached("result")()[0]["reason"], "previous_launch_stuck")
        self.assertEqual(len(self.left_over()), 1)
        self.quit_app(child)

    def test_a_note_about_another_process_is_ignored(self):
        folder = self.root / "run/council-startup"
        folder.mkdir()
        # The right pid, but another start: the number was used again.
        note = {"pid": self.box.pid, "mark": "0" * 32, "known": [[self.box.pid, 1]], "seen": False,
                "boot": launcher.boot_id()}
        (folder / "launcher.lock").write_text(json.dumps(note) + "\n")
        self.quit_app(self.opens())
        self.assertIsNone(self.box.poll())

    def test_being_ended_during_the_start_leaves_nothing_behind(self):
        for enter, signals in (("hang", [signal.SIGTERM]), ("stubborn", [signal.SIGTERM]),
                               ("hang", [signal.SIGHUP, signal.SIGTERM, signal.SIGTERM])):
            with self.subTest(enter=enter, signals=signals):
                (self.root / "calls").unlink(missing_ok=True)
                self.plan(enter=enter)
                child = self.launch()
                self.wait_for(lambda: self.calls("distrobox"))
                time.sleep(0.2)
                for sig in signals:
                    child.send_signal(sig)
                    time.sleep(0.1)
                self.assertEqual(child.wait(PATIENCE), 128 + signals[0])
                self.assertEqual(self.left_over(), [])

    def test_being_ended_during_a_question_to_podman_leaves_nothing_behind(self):
        for change in (dict(inspect="hang"), dict(states=["exited"], start=["hang_with_child"])):
            with self.subTest(change):
                (self.root / "calls").unlink(missing_ok=True)
                self.plan(**change)
                child = self.launch()
                self.wait_for(lambda: self.calls("podman", "start" if "start" in change else "container"))
                time.sleep(0.2)
                child.terminate()
                self.assertEqual(child.wait(PATIENCE), 128 + signal.SIGTERM)
                self.assertEqual(self.left_over(), [])
                self.plan(inspect="ok")

    def test_ending_the_launcher_later_does_not_end_council(self):
        child = self.opens()
        child.terminate()
        child.wait(PATIENCE)
        time.sleep(0.3)
        self.assertEqual(launcher.app_processes(self.app), self.apps())


class FailingComputer(Fixture):
    """The disk is full, or the account can't be looked up."""

    def reasons(self):
        return [e["reason"] for e in self.reached("result")() if "reason" in e]

    def test_nothing_is_launched_when_it_cannot_be_noted(self):
        self.plan(retries=1)
        self.fails("state_unwritable", writes=0)
        self.assertEqual(self.reasons(), ["state_unwritable"] * 2)
        self.assertEqual(self.calls("distrobox"), [])
        self.quit_app(self.opens())  # and once there is room again, it opens

    def test_a_full_disk_never_leads_to_a_second_launch(self):
        # However far the notes got, and with a wrapper that only descent can find.
        for writes in (0, 1, 2, 3):
            for enter in ("wrapped bare", "wrapped bare hang"):
                with self.subTest(writes=writes, enter=enter):
                    for name in ("calls", "apps", "go", "quit", "answer"):
                        (self.root / name).unlink(missing_ok=True)
                    self.plan(enter=enter, dialog="ok", retries=1, on_retry={"dialog": "wait"})
                    again = self.new("earlier_launch")
                    first = self.launch(writes=writes)
                    if writes:
                        self.wait_for(self.in_the_box("wrapper.py"))
                        self.pass_time(first)
                        self.wait_for(again)
                        self.pass_time(first)
                    self.wait_for(lambda: len(self.calls("dialog")) == 2)
                    launches = len(self.calls("distrobox"))
                    self.assertEqual(launches, 1 if writes else 0)
                    # Two more clicks while the message is open, and two after it was closed.
                    self.plan(dialog="ok")
                    clicks = [self.launch(launch=1, writes=0) for _ in range(2)]
                    self.assertTrue(all(c.wait(PATIENCE) in (0, 1) for c in clicks))
                    (self.root / "answer").touch()
                    time.sleep(0.5)
                    clicks = [self.launch(launch=1, writes=0) for _ in range(2)]
                    self.assertTrue(all(c.wait(PATIENCE) in (0, 1) for c in clicks))
                    self.assertEqual(len(self.calls("distrobox")), launches)
                    (self.root / "go").touch()
                    if launches:
                        self.wait_for(self.apps)
                    self.assertEqual(first.wait(PATIENCE), 1)
                    self.assertEqual(len(self.apps()), launches)
                    (self.root / "quit").touch()
                    self.wait_for(lambda: not self.left_over() and not launcher.app_processes(self.app))
                    (self.root / "run/council-startup/launcher.lock").unlink()

    def test_a_note_that_only_says_that_a_launch_began_is_never_built_on(self):
        self.plan(enter="wrapped bare")
        first = self.launch(writes=1)
        self.wait_for(self.in_the_box("wrapper.py"))
        time.sleep(0.5)
        first.kill()
        first.wait()
        # Nothing shows that the wrapper belongs to it, and nothing shows that there is none.
        self.assertEqual(self.launch(launch=1).wait(PATIENCE), 1)
        self.assertEqual(self.reasons(), ["handoff_uncertain"])
        self.assertEqual(len(self.calls("distrobox")), 1)
        # Its Council settles it.
        (self.root / "go").touch()
        self.wait_for(self.apps)
        self.assertEqual(self.launch().wait(PATIENCE), 0)
        (self.root / "quit").touch()
        self.wait_for(lambda: not self.left_over())
        (self.root / "quit").unlink()
        self.plan(enter="ok")
        self.quit_app(self.launch_and_open(2))

    def launch_and_open(self, count):
        child = self.launch()
        self.wait_for(lambda: len(self.apps()) == count and self.entries()[-1].get("result") == "opened")
        return child

    def test_being_ended_with_a_full_disk_leaves_a_warning_for_the_next_click(self):
        # The wrapper can only be found by descent, which ends with the launcher.
        for writes in (1, 2, 3):
            with self.subTest(writes):
                for name in ("calls", "apps", "go", "quit"):
                    (self.root / name).unlink(missing_ok=True)
                self.plan(enter="wrapped bare hang")
                first = self.launch(writes=writes)
                self.wait_for(self.in_the_box("wrapper.py"))
                time.sleep(0.5)
                first.terminate()
                self.assertEqual(first.wait(PATIENCE), 128 + signal.SIGTERM)
                self.assertEqual(self.launch(launch=1).wait(PATIENCE), 1)
                self.assertEqual(self.reasons()[-1], "handoff_uncertain")
                self.assertEqual(self.calls("dialog")[-1][3:], ["--reason", "handoff_uncertain"])
                self.assertEqual(len(self.calls("distrobox")), 1)
                (self.root / "go").touch()
                self.wait_for(self.apps)
                self.assertEqual(self.launch().wait(PATIENCE), 0)
                (self.root / "quit").touch()
                self.wait_for(lambda: not self.left_over())

    def test_a_click_while_council_is_open_says_so_with_a_full_disk_too(self):
        first = self.opens(writes=1)
        self.assertEqual(self.launch(writes=0).wait(PATIENCE), 0)
        self.assertEqual(self.entries()[-1]["result"], "already_open")
        self.assertIsNone(first.poll())
        self.quit_app(first)

    def test_a_damaged_note_or_one_from_before_a_restart(self):
        folder = self.root / "run/council-startup"
        folder.mkdir()
        note = folder / "launcher.lock"
        note.write_text("damaged\n")
        self.fails("handoff_uncertain")
        self.assertEqual(self.calls("distrobox"), [])
        os.utime(note, (1, 1))
        child = self.launch_and_open(1)
        self.quit_app(child)
        # A launch that only began, before the computer was started again.
        (self.root / "quit").unlink()
        note.write_text(json.dumps({"boot": "earlier", "pid": 0, "mark": "0" * 32, "known": [], "seen": False}) + "\n")
        self.quit_app(self.launch_and_open(2))

    def test_a_full_disk_after_the_start_does_not_stop_the_next_one(self):
        self.quit_app(self.opens(writes=1))
        (self.root / "quit").unlink()
        self.quit_app(self.launch_and_open(2))

    def test_an_account_that_cannot_be_looked_up_is_reported_in_time(self):
        for account in ("slow", "missing"):
            for home in (str(self.root), None):
                with self.subTest(lookup=account, home=home):
                    child = self.launch(env={"HOME": home, "XDG_STATE_HOME": None}, lookup=account, account=1)
                    self.assertEqual(child.wait(PATIENCE), 1)  # a slow lookup takes longer than that
                    self.assertEqual(self.calls("dialog")[-1][3:], ["--reason", "account_lookup_failed"])
                    self.assertTrue(Path(self.calls("dialog")[-1][2]).exists())
        self.assertEqual(self.calls("distrobox"), [])
        self.assertEqual(self.left_over(), [])

    def test_retry_after_the_account_is_back_opens_council(self):
        for account in ("slow once", "missing once"):
            with self.subTest(account):
                for name in ("calls", "apps", "quit"):
                    (self.root / name).unlink(missing_ok=True)
                self.plan(retries=1)
                child = self.launch(lookup=account, account=5)
                self.wait_for(self.apps)
                self.wait_for(lambda: self.entries()[-1].get("result") == "opened")
                self.assertEqual(len(self.calls("dialog")), 1)
                self.quit_app(child)

    def test_an_open_council_is_found_and_left_alone_without_the_account(self):
        first = self.opens()
        for account in ("slow", "missing"):
            self.assertEqual(self.launch(lookup=account).wait(PATIENCE), 0)
            self.assertEqual(self.entries()[-1]["result"], "already_open")
        self.assertEqual(launcher.app_processes(self.app), self.apps())
        self.assertIsNone(first.poll())

    def test_being_ended_during_the_account_lookup_leaves_nothing_behind(self):
        child = self.launch(lookup="slow", account=1)
        self.wait_for(self.reached("account"))
        child.terminate()
        self.assertEqual(child.wait(PATIENCE), 128 + signal.SIGTERM)
        self.assertEqual(self.left_over(), [])


class OneLockAndOneDeadline(Fixture):
    """The findings of the T667 review about second launches and late starts."""

    def pending(self, **limits):
        """A click whose launch stays under way: something in the box may still open Council."""
        child = self.launch(**limits)
        self.wait_for(self.in_the_box("wrapper.py"))
        self.pass_time(child)
        return child

    def test_the_lock_does_not_move_with_the_log_folder(self):
        # The state folder is away for one click and back for the next, or the other way round.
        away = self.root / "state/council"
        for first_away in (True, False):
            for running in (True, False):  # does the first launcher still run at the second click?
                with self.subTest(first_away=first_away, running=running):
                    for name in ("calls", "apps", "go", "quit", "answer"):
                        (self.root / name).unlink(missing_ok=True)
                    self.plan(enter="wrapped bare hang", dialog="ok")
                    self.block(away, first_away)
                    first = self.launch()
                    self.wait_for(self.in_the_box("wrapper.py"))
                    if not running:
                        self.pass_time(first)
                        self.assertEqual(first.wait(PATIENCE), 1)
                    self.block(away, not first_away)
                    second = self.launch(launch=1)
                    self.assertEqual(second.wait(PATIENCE), 0 if running else 1)
                    self.assertEqual(len(self.calls("distrobox")), 1)
                    (self.root / "go").touch()
                    self.wait_for(self.apps)
                    third = self.launch(env={"XDG_STATE_HOME": str(self.root / "other")})
                    self.assertEqual(third.wait(PATIENCE), 0)
                    self.assertEqual((len(self.apps()), len(self.calls("distrobox"))), (1, 1))
                    (self.root / "quit").touch()
                    self.pass_time(first)  # it may not have seen Council yet, and then waits for it
                    first.wait(PATIENCE)
                    self.wait_for(lambda: not self.left_over() and not launcher.app_processes(self.app))

    @staticmethod
    def block(folder, on):
        if on:
            if folder.is_dir():
                folder.rename(folder.with_name("kept"))
            folder.write_text("a file in the way")
        elif folder.is_file():
            folder.unlink()
            if folder.with_name("kept").exists():
                folder.with_name("kept").rename(folder)

    def test_no_lock_folder_means_no_launch(self):
        (self.root / "run/council-startup").write_text("a file in the way")
        self.fails("state_unwritable")
        self.fails("state_unwritable", env={"XDG_RUNTIME_DIR": str(self.root / "nowhere")})
        self.assertFalse((self.root / "nowhere").exists())
        self.assertEqual(self.calls("distrobox"), [])

    def test_an_open_council_is_found_without_the_lock_folder(self):
        first = self.opens()
        (self.root / "run/council-startup").rename(self.root / "run/kept")
        (self.root / "run/council-startup").write_text("a file in the way")
        self.assertEqual(self.launch().wait(PATIENCE), 0)
        self.assertEqual(self.entries()[-1]["result"], "already_open")
        self.quit_app(first)

    def test_retry_sees_what_another_click_launched_meanwhile(self):
        self.plan(enter="wrapped bare", dialog="wait", retries=1, on_retry={"dialog": "ok"})
        first = self.pending()
        self.wait_for(lambda: self.calls("dialog"))
        # Its launch comes to nothing, and another click makes one that is still under way.
        for pid in self.left_over():
            if str(self.root / "wrapper.py") in launcher.arguments(pid):
                self.kill(pid)
        self.wait_for(lambda: not self.left_over())
        self.plan(dialog="ok", retries=0)
        self.assertEqual(self.pending().wait(PATIENCE), 1)
        self.assertEqual(len(self.calls("distrobox")), 2)
        again = self.new("earlier_launch")
        (self.root / "answer").touch()
        self.wait_for(again)
        self.pass_time(first)
        self.assertEqual(first.wait(PATIENCE), 1)
        self.assertEqual(self.entries()[-2]["reason"], "handoff_uncertain")
        self.assertEqual(len(self.calls("distrobox")), 2)
        (self.root / "go").touch()
        self.wait_for(self.apps)
        time.sleep(0.5)
        self.assertEqual(len(self.apps()), 1)

    def test_retry_with_an_open_council_leaves_the_note_of_another_launch(self):
        # The first launcher stays with its own helper, and clears only its own note when that ends.
        self.plan(app="no_socket", enter="outlives", dialog="wait", retries=1, on_retry={"dialog": "ok"})
        first = self.launch(linger=LONG)
        self.wait_for(self.reached("handed_over"))
        self.pass_time(first)
        self.wait_for(lambda: self.calls("dialog"))
        self.kill(self.apps()[0])
        self.plan(app="ok", enter="outlives")
        second = self.launch()
        self.wait_for(lambda: len(self.apps()) == 2 and self.reached("opened")())
        note = self.root / "run/council-startup/launcher.lock"
        text = note.read_text()
        (self.root / "answer").touch()
        self.wait_for(lambda: [e for e in self.reached("result")() if e.get("result") == "already_open"])
        first.terminate()
        first.wait(PATIENCE)
        self.assertEqual(note.read_text(), text)
        self.assertEqual(len(self.apps()), 2)
        second.terminate()

    def attempt(self):
        a = launcher.Attempt("claude", self.app, launcher.Log(None))
        a.podman, a.distrobox = str(self.root / "bin/podman"), str(self.root / "bin/distrobox")
        a.user, a.waiting_for, a.starts = "someone", "container_init_timeout", 0
        a.ready_by = time.monotonic() - 0.001
        self.addCleanup(lambda: a.lock is None or os.close(a.lock))
        return a

    def test_nothing_is_started_after_the_deadline(self):
        a = self.attempt()
        for ask in (a.inspect, a.start, a.app_problem, lambda: a.inside("user", "id", "-u"), a.make_ready):
            try:
                ask()
            except launcher.Failed:
                pass
        a.lock = os.open(self.root / "lock", os.O_RDWR | os.O_CREAT, 0o600)
        with self.assertRaises(launcher.Failed) as e:
            a.hand_over()
        self.assertEqual(e.exception.reason, "handoff_timeout")
        self.assertEqual(os.fstat(a.lock).st_size, 0)  # nothing was launched, so nothing is noted
        time.sleep(0.3)
        self.assertEqual(self.lines("calls"), [])

    def test_a_start_is_not_repeated_after_the_deadline(self):
        for ready in (0.3, 0.6, 0.75, 0.9, 1.2, 1.6):
            with self.subTest(ready):
                before = len(self.reached("start")())
                self.plan(states=["exited"], after_failure=["exited"], start=[HICCUP], inspect="slow")
                child = self.launch(ready=ready)
                self.assertEqual(child.wait(PATIENCE), 1)
                starts = self.reached("start")()[before:]
                asked = [e for e in starts if "took_ms" in e]
                for e in asked:
                    self.assertLessEqual(e["elapsed_ms"] - e["took_ms"], ready * 1000)
                if asked:
                    # The limit can also come while Podman is still at it. Then nobody knows what became of that start.
                    self.assertEqual(self.reached("result")()[-1]["reason"],
                                     "container_start_timeout" if asked[-1]["timed_out"] else "storage_mount_failure")

    def test_a_dialog_that_writes_to_a_full_error_output_does_not_block_the_message(self):
        self.program("bin/kdialog", COMMON.format(python=sys.executable, root=str(self.root), app=self.app)
                     + "called('kdialog')\n")
        self.plan(there=False, dialog="noisy")
        out, into = Telling.full_pipe()
        self.addCleanup(os.close, out)
        child = self.launch(stderr=into, stdout=into, write=0.5)
        os.close(into)
        self.assertEqual(child.wait(PATIENCE), 1)
        self.assertEqual(len(self.calls("kdialog", "--title", "Council", "--error")), 1)


class Telling(Fixture):
    def test_nothing_is_retried_until_the_user_asks(self):
        self.plan(there=False, dialog="wait", retries=1, on_retry={"there": True})
        child = self.launch()
        self.wait_for(lambda: self.calls("dialog"))
        before = len(self.calls("podman"))
        time.sleep(0.5)
        self.assertEqual(len(self.calls("podman")), before)
        (self.root / "answer").touch()
        self.wait_for(self.reached("opened"))
        self.quit_app(child)

    def test_a_click_while_the_message_is_open_can_start_council_and_retry_makes_no_second(self):
        self.plan(there=False, dialog="wait", retries=1)
        first = self.launch()
        self.wait_for(lambda: self.calls("dialog"))
        self.plan(there=True)
        self.launch()
        self.wait_for(self.reached("opened"))
        (self.root / "answer").touch()
        self.assertEqual(first.wait(PATIENCE), 0)
        self.assertEqual(len(self.apps()), 1)

    def test_without_the_dialog_a_desktop_message_is_used(self):
        self.program("bin/kdialog", COMMON.format(python=sys.executable, root=str(self.root), app=self.app)
                     + "called('kdialog')\n")
        self.plan(there=False, dialog="broken")
        self.assertEqual(self.launch().wait(PATIENCE), 1)
        (self.root / "installed/council-startup-dialog.py").unlink()
        self.assertEqual(self.launch().wait(PATIENCE), 1)
        shown = self.calls("kdialog", "--title", "Council", "--error")
        self.assertEqual(len(shown), 2)
        self.assertIn("doesn't exist", shown[0][-1])

    def test_with_nothing_to_show_a_message_it_still_ends_and_says_so(self):
        self.plan(there=False, dialog="broken")
        self.assertEqual(self.launch().wait(PATIENCE), 1)
        self.assertIn("container_missing", (self.root / "stderr").read_text())

    def test_the_log_is_private_and_holds_no_output_names_or_paths(self):
        self.plan(states=["exited"], start=[HICCUP, HICCUP, "Error: " + SECRET])
        self.fails("container_start_failed")
        self.plan(states=["running"], start=["ok"])
        self.opens()
        folder = self.root / "state/council/startup"
        self.assertEqual(folder.stat().st_mode & 0o777, 0o700)
        for path in folder.iterdir():
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        for path in self.logs():
            text = path.read_text()
            for private in (SECRET, str(self.root), "overlay", "passwd"):
                self.assertNotIn(private, text)
            for line in text.splitlines():
                entry = json.loads(line)
                self.assertRegex(entry["time"], r"^\d{4}-\d\d-\d\dT.*\+00:00$")
                self.assertIsInstance(entry["elapsed_ms"], int)
        failed = [e for e in self.entries() if e["stage"] == "start_failed"]
        self.assertEqual([(e["attempt"], e["exit_code"]) for e in failed], [(1, 125), (2, 125), (3, 125)])

    def test_old_logs_go_and_a_log_has_a_limit(self):
        folder = self.root / "state/council/startup"
        folder.mkdir(parents=True)
        for i in range(15):
            (folder / f"startup-20200101T0000{i:02}-1.log").write_text("{}\n")
        (folder / "mine.txt").write_text("not a log")
        log = launcher.Log(str(folder))
        log.flush()
        self.assertEqual(len(self.logs()), launcher.KEEP_LOGS)
        self.assertTrue((folder / "mine.txt").exists())
        for n in range(4000):
            log("inspect", exit_code=n, timed_out=False, reason="a" * 40)
        log("result", reason=SECRET)
        log.flush()
        self.assertLess(os.path.getsize(log.path), launcher.MAX_LOG + 1000)
        self.assertEqual(json.loads(Path(log.path).read_text().splitlines()[-1])["reason"], "other")

    def probes(self):
        folder = self.root / "state/council/startup"
        folder.mkdir(parents=True)
        log = launcher.Log(str(folder))

        def lines():
            log.flush()
            return [{k: v for k, v in json.loads(line).items() if k not in ("time", "elapsed_ms", "took_ms")}
                    for line in Path(log.path).read_text().splitlines()]
        return log, lines

    def test_the_same_answer_again_is_counted(self):
        log, lines = self.probes()
        for n in range(1000):
            log("inspect", exit_code=0, timed_out=False, took_ms=n)
            log("container", state="running", health="starting", container_exit_code=0)
        inspect = {"stage": "inspect", "exit_code": 0, "timed_out": False}
        starting = {"stage": "container", "state": "running", "health": "starting", "container_exit_code": 0}
        self.assertEqual(lines(), [inspect, starting])
        # A new answer is written at once, after the count of the old one.
        log("container", state="running", health="unhealthy", container_exit_code=0)
        self.assertEqual(lines()[2:], [{**starting, "repeated": 999}, {**starting, "health": "unhealthy"}])
        # And so is a new failure of a probe that had worked.
        log("inspect", exit_code=125, timed_out=False, took_ms=1)
        self.assertEqual(lines()[4:], [{**inspect, "repeated": 999}, {**inspect, "exit_code": 125}])

    def test_steps_are_always_written_and_come_after_the_counts(self):
        log, lines = self.probes()
        for attempt in (1, 1, 1):
            log("exists", exit_code=0)
            log("exists", exit_code=0)
            log("start_failed", reason="container_start_failed", attempt=attempt, exit_code=125)
        once = [("exists", None), ("exists", 1), ("start_failed", None)]
        self.assertEqual([(e["stage"], e.get("repeated")) for e in lines()], once * 3)

    def test_a_long_wait_shows_its_count_before_it_ends(self):
        before = launcher.SUMMARY
        self.addCleanup(setattr, launcher, "SUMMARY", before)
        launcher.SUMMARY = LONG
        log, lines = self.probes()
        log("inspect", exit_code=0)
        log("inspect", exit_code=0)
        self.assertEqual(len(lines()), 1)
        launcher.SUMMARY = 0
        log("inspect", exit_code=0)
        self.assertEqual([e.get("repeated") for e in lines()], [None, 2])

    def test_a_wait_writes_few_lines_and_loses_no_answer(self):
        """A box that never finishes its setup: many looks, and the window still gets its facts."""
        self.plan(pid=os.getpid())
        self.fails("container_init_timeout", after=[self.called("podman", "container", "inspect", times=6)])
        asked = len(self.calls("podman", "container", "inspect"))
        answers = {}
        for stage in ("inspect", "container"):
            told = [e for e in self.reached(stage)() if not e.get("timed_out")]
            self.assertLessEqual(len(told), 2)
            answers[stage] = sum(e.get("repeated", 1) for e in told)
        self.assertEqual(answers["inspect"], answers["container"])
        self.assertIn(asked - answers["inspect"], (0, 1))  # the last question can run out of time

    def test_a_log_that_is_being_shown_is_never_rotated_away(self):
        self.plan(there=False, dialog="wait")
        child = self.launch()
        self.wait_for(lambda: self.calls("dialog"))
        shown = Path(self.calls("dialog")[0][2])
        folder = shown.parent
        for i in range(15):
            (folder / f"startup-29990101T0000{i:02}-1.log").write_text("{}\n")
        launcher.Log(str(folder))
        self.assertTrue(shown.exists())
        (self.root / "answer").touch()
        child.wait(PATIENCE)
        for i in range(15, 30):
            (folder / f"startup-29990101T0000{i:02}-1.log").write_text("{}\n")
        launcher.Log(str(folder))
        self.assertFalse(shown.exists())

    @staticmethod
    def full_pipe():
        """The writing end of a pipe that takes nothing more, and the end that keeps it open."""
        out, into = os.pipe()
        os.set_blocking(into, False)
        try:
            while True:
                os.write(into, b"x" * 4096)
        except BlockingIOError:
            os.set_blocking(into, True)
        return out, into

    def test_a_log_that_blocks_holds_nothing_up(self):
        old = dict(vars(launcher.T))
        self.addCleanup(vars(launcher.T).update, old)
        vars(launcher.T).update(ready=0, launch=0, stable=0, open=0, late=0, stall=0.3, write=0.2)
        (self.root / "logs").mkdir()
        log = launcher.Log(str(self.root / "logs"))
        out, into = self.full_pipe()
        self.addCleanup(os.close, out)
        log.file = into
        attempt = launcher.Attempt("claude", self.app, log)
        stuck = threading.Event()
        self.addCleanup(stuck.set)
        attempt.run = lambda: (log("inspect", exit_code=0), stuck.wait())
        begin = time.monotonic()
        with self.assertRaises(launcher.Failed):
            launcher.supervise(attempt)
        log("result", result="failed", reason="launcher_stalled")
        log.flush()
        self.assertLess(time.monotonic() - begin, PATIENCE)  # the pipe and the run are blocked for good

    def test_an_error_output_that_blocks_does_not_keep_the_message_away(self):
        self.program("bin/kdialog", COMMON.format(python=sys.executable, root=str(self.root), app=self.app)
                     + "called('kdialog')\n")
        self.plan(there=False, dialog="broken")
        out, into = self.full_pipe()
        self.addCleanup(os.close, out)
        child = self.launch(stderr=into, write=0.5)
        os.close(into)
        self.assertEqual(child.wait(PATIENCE), 1)
        self.assertEqual(len(self.calls("kdialog", "--title", "Council", "--error")), 1)

    def test_without_a_state_folder_set_the_log_goes_below_home(self):
        # HOME isn't this account's folder here. That one must stay untouched.
        account = Path(launcher.pwd.getpwuid(os.getuid()).pw_dir)
        self.assertNotEqual(account.resolve(), self.root)
        theirs = account / ".local/state/council/startup"
        before = sorted(theirs.iterdir()) if theirs.exists() else None
        self.plan(there=False)
        for unset in (None, "", "relative/state"):
            self.assertEqual(self.launch(env={"XDG_STATE_HOME": unset}).wait(PATIENCE), 1)
        folder = self.root / ".local/state/council/startup"
        self.assertEqual(folder.stat().st_mode & 0o777, 0o700)
        logs = list(folder.glob("startup-*.log"))
        self.assertEqual(len(logs), 3)
        for path in [*logs, self.root / "run/council-startup/launcher.lock"]:
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(sorted(theirs.iterdir()) if theirs.exists() else None, before)
        self.assertFalse((self.root / "state/council").exists())

    def test_a_home_that_cannot_be_one_gives_way_to_the_accounts_folder(self):
        account = self.root / "account"
        account.mkdir()
        entry = mock.Mock(pw_dir=str(account))
        for home in (None, "", "relative", str(self.root / "nowhere")):
            env = {} if home is None else {"HOME": home}
            with self.subTest(home), mock.patch.dict(os.environ, env, clear=True), \
                    mock.patch.object(launcher.pwd, "getpwuid", return_value=entry):
                self.assertEqual(launcher.state_folder(), str(account / ".local/state/council/startup"))
        self.assertFalse((self.root / "nowhere").exists())

    def test_a_folder_that_cannot_be_used_falls_back_to_the_runtime_folder(self):
        (self.root / "state/council").write_text("a file in the way")
        self.launch()
        self.wait_for(lambda: list((self.root / "run/council-startup").glob("*.log")))
        self.wait_for(lambda: self.apps())


class Pieces(unittest.TestCase):
    def test_only_the_exact_storage_failure_is_a_hiccup(self):
        self.assertTrue(launcher.storage_hiccup(HICCUP))
        for other in ("", "Error: open /x/overlay/ab/merged/etc/passwd: no such file or directory",
                      HICCUP.replace("no such file or directory", "permission denied"),
                      HICCUP.replace("/merged/etc/passwd", "/merged/etc/hosts")):
            self.assertFalse(launcher.storage_hiccup(other), other)

    def test_every_reason_is_safe_and_documented(self):
        used = set(re.findall(r'"([a-z]+(?:_[a-z]+)+)"', LAUNCHER.read_text()))
        doc = (LAUNCHER.parents[1] / "docs/startup-launcher.md").read_text()
        for reason in launcher.REASONS:
            self.assertRegex(reason, r"^[a-z]+(_[a-z]+)*$")
            self.assertIn(reason, used)
            self.assertIn(f"`{reason}`", doc)
        for reason in re.findall(r'Failed\("(\w+)"\)', LAUNCHER.read_text()):
            self.assertIn(reason, launcher.REASONS)


if __name__ == "__main__":
    unittest.main()
