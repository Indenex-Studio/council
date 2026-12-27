"""The bounded launcher (docs/startup-launcher.md) against stand-in Podman, Distrobox and Council programs.

Everything runs in a temporary folder with a PATH that holds only the stand-ins: no container, desktop,
journal or account is touched. The launcher runs as a real process, with shortened time limits.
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

# Runs the real launcher file with short limits. The launcher itself has no switch for this.
DRIVER = """
import importlib.util, json, sys
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("council_launcher", sys.argv[1])
m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)
m.__file__ = sys.argv[2]
m.CONTAINER_MARK = sys.argv[2] + ".inside"
vars(m.T).update(json.loads(sys.argv[3]))
sys.exit(m.main(sys.argv[4:]))
"""
FAST = dict(ready=6, launch=2, stable=0.3, open=2, late=0.4, stall=8, query=0.8, start=1, poll=0.05,
            poll_max=0.2, settle=0.2, term=0.5, kill=0.5)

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
    time.sleep(60)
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
    states = p["states"]
    if len(states) > 1: save(states=states[1:])
    print(json.dumps([{{"State": {{"Status": states[0], "Pid": p["pid"] if states[0] == "running" else 0,
        "StartedAt": p["started"], "ExitCode": 0, "Health": {{"Status": p["health"]}}}},
        "Config": {{"Env": ["TOKEN=" + p["secret"]]}}}}]))
    sys.exit(0)
if args[0] == "start":
    todo = p["start"]
    if len(todo) > 1: save(start=todo[1:])
    if todo[0] == "ok": save(states=p["after_start"]); sys.exit(0)
    if todo[0] == "hang": hang()
    if todo[0] == "hang_but_works": save(states=["running"]); hang()
    if todo[0] == "someone_else": save(states=["running"]); sys.exit(125)
    print(todo[0], file=sys.stderr); sys.exit(125)
if args[0] == "exec":
    assert args[1:5] == ["--user", p["user"], "--env", "LC_ALL=C"], args
    what = args[6]
    if p["exec"] == "hang": hang()
    if p["exec"] == "broken": sys.exit(125)
    if what == "id": print(p["uid"]); sys.exit(0)
    if what == "test": sys.exit(p["app_test"] if args[7] == "-x" else p["display_test"])
    if what == "ldd": print(p["ldd"]); sys.exit(0)
    if what == "systemctl": print(p["systemctl"]); sys.exit(0)
    if what == "stat": print(p["marker"]); sys.exit(0)
sys.exit("unexpected " + repr(args))
"""

# What `distrobox enter` ends up as: a process that stays until the app ends, with the app beside it.
DISTROBOX = COMMON + """
called("distrobox")
assert sys.argv[1:] == ["enter", "claude", "--", app], sys.argv
json.dump(dict(os.environ), open(root + "/env.json", "w"))
print({secret!r}, file=sys.stderr)
p = plan()
if p["enter"] == "hang": time.sleep(60)
if p["enter"] == "refuse": sys.exit(126)
if p["enter"] == "slow": time.sleep(1)
sys.exit(subprocess.Popen([app, "-c", open(root + "/app.py").read()], executable=sys.executable,
                          start_new_session=True).wait())
"""

APP = """
import json, os, socket, time
root = {root!r}
p = json.load(open(root + "/plan.json"))
with open(root + "/apps", "a") as f: f.write(str(os.getpid()) + "\\n")
if p["app"] == "crash": time.sleep(0.25); raise SystemExit(1)
if p["app"] == "no_socket": time.sleep(60)
path = os.environ["XDG_RUNTIME_DIR"] + "/council/mcp.sock"
os.makedirs(os.path.dirname(path), exist_ok=True)
if os.path.exists(path): os.unlink(path)
s = socket.socket(socket.AF_UNIX); s.bind(path); s.listen()
until = time.time() + 60
while time.time() < until and not os.path.exists(root + "/quit"): time.sleep(0.05)
"""

DIALOG = COMMON + """
called("dialog")
a = sys.argv[1:]
assert a[0] == "--diagnostics" and os.path.isfile(a[1]) and a[2] == "--reason" and len(a) == 4, a
p = plan()
if p["dialog"] == "broken": sys.exit(1)
if p["dialog"] == "wait":
    while not os.path.exists(root + "/answer"): time.sleep(0.05)
if p["retries"] > 0:
    p["on_retry"]["retries"] = p["retries"] - 1
    save(**p["on_retry"]); sys.exit(10)
sys.exit(0)
"""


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
        (self.root / "app.py").write_text(APP.format(**fields))
        self.program("bin/podman", PODMAN.format(**fields))
        self.program("bin/distrobox", DISTROBOX.format(**fields))
        self.program("installed/council-startup-dialog.py", DIALOG.format(**fields))
        # The box's main process, resting in Distrobox's loop.
        box = subprocess.Popen(["/bin/sh", "-c", "while :; do sleep 15; done"], start_new_session=True)
        self.box = box
        self.children = []
        self.addCleanup(self.end_everything)
        self.plan(there=True, states=["running"], after_start=["running"], start=["ok"], pid=box.pid,
                  started="2026-12-27T10:00:00.123456789+01:00", health="", inspect="ok", exec="ok",
                  user=launcher.pwd.getpwuid(os.getuid()).pw_name, uid=os.getuid(), app_test=0, display_test=0,
                  ldd="libc.so.6 => /lib/libc.so.6", systemctl="running", marker=0, enter="ok", app="ok",
                  dialog="ok", retries=0, on_retry={}, secret=SECRET)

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

    def launch(self, *args, env=None, **limits):
        e = {"PATH": str(self.root / "bin"), "HOME": str(self.root), "XDG_STATE_HOME": str(self.root / "state"),
             "XDG_RUNTIME_DIR": str(self.root / "run"), "WAYLAND_DISPLAY": "wayland-0", "DISPLAY": ":0",
             "XDG_CURRENT_DESKTOP": "KDE", "SECRET_TOKEN": SECRET, **(env or {})}
        out = open(self.root / "stderr", "ab")
        self.addCleanup(out.close)
        child = subprocess.Popen(
            [sys.executable, "-c", DRIVER, str(LAUNCHER), str(self.root / "installed/council-launcher.py"),
             json.dumps({**FAST, **limits}), *(args or ("--box", "claude", "--app", self.app))],
            env={k: v for k, v in e.items() if v is not None}, stdin=subprocess.DEVNULL, stdout=out, stderr=out,
            start_new_session=True)
        self.children.append(child)
        return child

    def wait_for(self, what, seconds=10):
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
        return [json.loads(line) for path in self.logs() for line in path.read_text().splitlines()]

    def stages(self):
        return [e["stage"] for e in self.entries()]

    def reached(self, stage):
        return lambda: [e for e in self.entries() if e["stage"] == stage]

    def quit_app(self, child):
        (self.root / "quit").touch()
        self.assertEqual(child.wait(10), 0)

    def opens(self, **limits):
        child = self.launch(**limits)
        self.wait_for(self.reached("opened"))
        self.assertIsNone(child.poll())
        self.assertEqual(len(self.apps()), 1)
        return child

    def fails(self, reason, *args, code=1, **limits):
        begin = time.time()
        child = self.launch(*args, **limits)
        self.assertEqual(child.wait(20), code)
        took = time.time() - begin
        self.assertEqual(self.entries()[-1]["stage"], "dialog")
        self.assertEqual(self.reached("result")()[-1]["reason"], reason)
        self.assertEqual(self.calls("dialog")[-1][3:], ["--reason", reason])
        self.never_touched_the_box()
        return took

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
        self.quit_app(self.opens())
        self.assertEqual(len(self.calls("podman", "start")), 1)

    def test_a_start_lost_to_someone_else_counts(self):
        self.plan(states=["exited"], start=["someone_else"])
        self.quit_app(self.opens())

    def test_box_that_changes_during_the_checks_is_checked_again(self):
        self.plan(states=["running", "stopping", "running"])
        self.quit_app(self.opens())
        self.assertEqual(len(self.reached("ready_check")()), 2)

    def test_box_with_its_own_init_system(self):
        self.box.kill()
        self.box.wait()
        script = self.root / "systemd"
        script.write_text("#!/bin/sh\nwhile :; do read -r x; done\n")
        script.chmod(0o755)
        self.box = subprocess.Popen([str(script)], stdin=subprocess.PIPE, start_new_session=True)
        self.addCleanup(self.box.stdin.close)
        self.plan(pid=self.box.pid, started="", app="no_socket")
        child = self.launch()
        self.wait_for(self.reached("handed_over"))
        self.assertEqual(self.reached("ready_check")()[0]["evidence"], "init_system")
        self.kill(self.apps()[0])
        self.assertEqual(child.wait(10), 0)
        self.assertNotIn("not_yet_open", self.stages())

    def test_council_without_a_socket_is_left_alone(self):
        self.plan(app="no_socket")
        child = self.launch()
        self.wait_for(self.reached("not_yet_open"))
        self.assertIsNone(child.poll())
        self.assertTrue(launcher.app_processes(self.app))
        self.assertEqual(self.calls("dialog"), [])

    def test_a_socket_left_by_an_earlier_council_does_not_count(self):
        (self.root / "run/council").mkdir()
        with socket.socket(socket.AF_UNIX) as old:
            old.bind(str(self.root / "run/council/mcp.sock"))
            old.listen()
            self.plan(app="no_socket")
            self.launch()
            self.wait_for(self.reached("not_yet_open"))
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
        self.plan(states=["exited"], start=["hang"])
        self.assertLess(self.fails("container_start_timeout", ready=3), 7)
        self.assertEqual(len(self.calls("podman", "start")), 1)

    def test_states(self):
        for change, reason in (
            (dict(there=False), "container_missing"),
            (dict(states=["paused"]), "container_paused"),
            (dict(states=["removing"]), "container_removing"),
            (dict(states=["stopping"]), "container_transition_timeout"),
            (dict(states=["exited"], after_start=["exited"]), "container_exited"),
            (dict(states=["surprise"]), "container_state_unknown"),
            (dict(health="unhealthy"), "container_unhealthy"),
            (dict(inspect="hang"), "podman_unresponsive"),
            (dict(inspect="error"), "podman_error"),
        ):
            with self.subTest(reason):
                before = json.loads((self.root / "plan.json").read_text())
                self.plan(**change)
                self.assertLess(self.fails(reason, ready=2.5), 9)
                self.plan(**before)
        self.assertEqual(self.calls("distrobox"), [])

    def test_running_is_not_enough(self):
        for change, reason in (
            (dict(app_test=1), "app_missing"),
            (dict(ldd="libwebkit.so => not found"), "app_dependency_missing"),
            (dict(uid=12345), "container_user_missing"),
            (dict(exec="broken"), "container_user_missing"),
            (dict(exec="hang"), "podman_unresponsive"),
            # Setup still under way: a process that isn't resting in the loop, in a box that just started.
            (dict(pid=os.getpid(), started=""), "container_init_timeout"),
        ):
            with self.subTest(reason):
                before = json.loads((self.root / "plan.json").read_text())
                self.plan(**change)
                self.assertLess(self.fails(reason, ready=2.5), 9)
                self.plan(**before)
        self.assertEqual(self.calls("distrobox"), [])

    def test_no_way_to_the_desktop(self):
        self.plan(display_test=1)
        self.fails("display_unavailable", ready=1.5, env={"DISPLAY": None})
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
        attempt = launcher.Attempt("claude", self.app, None, launcher.Log(None))
        attempt.run = lambda: time.sleep(3)
        old = dict(vars(launcher.T))
        self.addCleanup(vars(launcher.T).update, old)
        vars(launcher.T).update(ready=0, launch=0, stable=0, open=0, late=0, stall=0.2)
        with self.assertRaises(launcher.Failed) as e:
            launcher.supervise(attempt)
        self.assertEqual(e.exception.reason, "launcher_stalled")


class HandingOver(Fixture):
    def helpers(self):
        return [pid for pid in launcher.processes()
                if str(self.root / "bin/distrobox") in launcher.arguments(pid)]

    def test_enter_that_hangs_is_ended_and_reported(self):
        self.plan(enter="hang")
        self.assertLess(self.fails("handoff_timeout"), 10)
        self.assertEqual(self.helpers(), [])
        self.assertEqual(self.apps(), [])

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
        self.assertEqual(self.launch().wait(10), 0)
        self.assertEqual(self.entries()[-1]["result"], "already_open")
        self.assertEqual(len(self.calls("distrobox")), 1)
        self.assertEqual(launcher.app_processes(self.app), self.apps())

    def test_council_that_is_open_is_found_after_an_update_replaced_its_file(self):
        self.opens()
        new = self.root / "app/new"
        new.write_text("new version")
        new.replace(self.app)
        self.assertEqual(self.launch().wait(10), 0)
        self.assertEqual(len(self.apps()), 1)

    def test_helpers_of_council_are_not_council(self):
        # As main.rs tells them apart: the same program with `mcp` or `node` first.
        for word in ("mcp", "node"):
            (self.root / word).write_text("sleep 30; true\n")
            child = subprocess.Popen([self.app, word], executable="/bin/sh", cwd=self.root, start_new_session=True)
            self.children.append(child)
            self.wait_for(lambda: launcher.arguments(child.pid) == [self.app, word])
        self.assertEqual(launcher.app_processes(self.app), [])
        self.quit_app(self.opens())

    def test_council_that_is_just_closing_does_not_block_a_new_one(self):
        old = subprocess.Popen([self.app, "-c", "import time; time.sleep(1)"], executable=sys.executable)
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
        self.assertEqual(self.launch().wait(10), 0)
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
        self.wait_for(self.reached("opened"))
        self.assertEqual(self.reached("result")()[0]["reason"], "previous_launch_stuck")
        self.assertEqual(len(self.helpers()), 1)
        self.quit_app(child)

    def test_a_note_about_another_process_is_ignored(self):
        folder = self.root / "state/council/startup"
        folder.mkdir(parents=True)
        note = {"boot": launcher.boot_id(), "pid": self.box.pid, "start": launcher.process_start(self.box.pid) + 1}
        (folder / "launcher.lock").write_text(json.dumps(note))
        self.quit_app(self.opens())
        self.assertIsNone(self.box.poll())

    def test_being_ended_during_the_start_leaves_nothing_behind(self):
        self.plan(enter="hang")
        child = self.launch(launch=20)
        self.wait_for(lambda: self.calls("distrobox"))
        child.terminate()
        self.assertEqual(child.wait(10), 128 + signal.SIGTERM)
        self.assertEqual(self.helpers(), [])

    def test_ending_the_launcher_later_does_not_end_council(self):
        child = self.opens()
        child.terminate()
        child.wait(10)
        time.sleep(0.3)
        self.assertEqual(launcher.app_processes(self.app), self.apps())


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
        self.assertEqual(first.wait(10), 0)
        self.assertEqual(len(self.apps()), 1)

    def test_without_the_dialog_a_desktop_message_is_used(self):
        self.program("bin/kdialog", COMMON.format(python=sys.executable, root=str(self.root), app=self.app)
                     + "called('kdialog')\n")
        self.plan(there=False, dialog="broken")
        self.assertEqual(self.launch().wait(10), 1)
        (self.root / "installed/council-startup-dialog.py").unlink()
        self.assertEqual(self.launch().wait(10), 1)
        shown = self.calls("kdialog", "--title", "Council", "--error")
        self.assertEqual(len(shown), 2)
        self.assertIn("doesn't exist", shown[0][-1])

    def test_with_nothing_to_show_a_message_it_still_ends_and_says_so(self):
        self.plan(there=False, dialog="broken")
        self.assertEqual(self.launch().wait(10), 1)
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
        self.addCleanup(log.file.close)
        self.assertEqual(len(self.logs()), launcher.KEEP_LOGS)
        self.assertTrue((folder / "mine.txt").exists())
        for _ in range(4000):
            log("inspect", exit_code=0, timed_out=False, reason="a" * 40)
        log("result", reason=SECRET)
        self.assertLess(os.path.getsize(log.path), launcher.MAX_LOG + 1000)
        self.assertEqual(json.loads(Path(log.path).read_text().splitlines()[-1])["reason"], "other")

    def test_without_a_state_folder_set_the_log_goes_below_home(self):
        # HOME isn't this account's folder here. That one must stay untouched.
        account = Path(launcher.pwd.getpwuid(os.getuid()).pw_dir)
        self.assertNotEqual(account.resolve(), self.root)
        theirs = account / ".local/state/council/startup"
        before = sorted(theirs.iterdir()) if theirs.exists() else None
        self.plan(there=False)
        for unset in (None, "", "relative/state"):
            self.assertEqual(self.launch(env={"XDG_STATE_HOME": unset}).wait(10), 1)
        folder = self.root / ".local/state/council/startup"
        self.assertEqual(folder.stat().st_mode & 0o777, 0o700)
        logs = list(folder.glob("startup-*.log"))
        self.assertEqual(len(logs), 3)
        for path in [*logs, folder / "launcher.lock"]:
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

    def test_start_times(self):
        at = launcher.started_at
        self.assertEqual(at("2026-12-27T10:00:00.123456789+01:00"), at("2026-12-27T09:00:00Z"))
        self.assertEqual(at("2026-12-27 09:00:00 +0000 UTC"), at("2026-12-27T09:00:00Z"))
        for none in ("", None, "0001-01-01T00:00:00Z", "soon"):
            self.assertIsNone(at(none))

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
