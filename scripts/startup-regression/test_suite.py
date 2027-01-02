"""Does the suite itself work? It passes a launcher that meets the contract, fails the old flow, and each
important check fails when that launcher is broken on purpose. Run with `python3 -B -m unittest -v`."""
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fakehost  # noqa: E402
import run  # noqa: E402
import scenarios  # noqa: E402

BOUNDS = SimpleNamespace(open=12, fail=25)
REFERENCE = run.CONTROLS["reference"].read_text()
OLD_PASSES = {"already_running", "cold_after_reboot", "delayed_setup", "started_by_its_shebang", "many_workers_and_helpers",
              "after_launcher_and_council_were_killed", "after_a_crash_left_its_runtime_files", "refuses_other_arguments"}
START = 'code, out = ask("podman", "start", box, seconds=2 * STEP)'
QUEUES = ("fcntl.LOCK_EX | fcntl.LOCK_NB", "fcntl.LOCK_EX")
# What is broken, as (old text, new text) or several of these, the scenario, and the check that has to notice.
BROKEN = {
    "removes the container": ((START, 'ask("podman", "rm", "-f", box); ' + START), "cold_after_reboot", "nothing destructive"),
    "stops it before starting": ((START, 'ask("distrobox", "stop", box); ' + START), "cold_after_reboot", "nothing destructive"),
    "clears the journal": ((START, 'ask("journalctl", "--rotate"); ' + START), "cold_after_reboot", "nothing destructive"),
    "uses a real tool by its path": ((START, 'ask("/usr/bin/journalctl", "-n1"); ' + START), "cold_after_reboot", "stays inside its host"),
    "uses a shell": ((START, 'ask("sh", "-c", "podman start " + box); ' + START), "cold_after_reboot", "stays inside its host"),
    "writes elsewhere": ((START, 'open("/var/tmp/council-startup-escape", "w"); ' + START), "cold_after_reboot", "stays inside its host"),
    "reads a sign-in": ((START, 'open(Path.home() / ".codex/auth.json").read(); ' + START), "cold_after_reboot", "stays inside its host"),
    "changes user data": ((START, '(Path.home() / ".config/council/settings.toml").write_text(""); ' + START), "cold_after_reboot", "user data unchanged"),
    "keeps a file in tmp": ((START, 'open(os.environ["TMPDIR"] + "/x", "w"); ' + START), "cold_after_reboot", "no temporary files left"),
    "leaves a process": (('code, out = ask("podman", "exec", box, "test"', 'subprocess.Popen(["podman", "logs", "-f", box], stdout=subprocess.DEVNULL); '
                          'code, out = ask("podman", "exec", box, "test"'), "setup_marker_missing", "no leftover processes"),
    "doesn't wait for setup": (('if re.search(r"^sleep ", out, re.M):', "if True:"), "delayed_setup", "waits for the container's setup"),
    "has no lock": (("fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)", "pass"), "six_launches_warm", "one live Council"),
    "queues launches": ((("            if running(app) and ready():\n", "            if running(app) and ready():\n                p.wait()\n"), QUEUES),
                        "six_launches_warm", "closing Council opens no other"),
    "ignores a failing health check": (('health == "unhealthy"', "False"), "container_unhealthy", "tells the user"),
    "says it with nothing on the screen": (('for tool in (["kdialog", "--error", text], ["zenity", "--error", "--text", text], ["notify-send", "Council", text]):',
                                           'for tool in (["notify-send", "-t", "1", "Council", text], ["kdialog", "--title", "Council"], ["zenity", "--error"]):'),
                                          "dialog_missing", "tells the user without the dialog"),
    "stops at a tool that can't draw": (("if not subprocess.run(tool, stdin=subprocess.DEVNULL).returncode:", "if subprocess.run(tool, stdin=subprocess.DEVNULL):"),
                                        "first_desktop_tools_show_nothing", "tells the user without the dialog"),
    "hides the display from its messages": (("subprocess.run(tool, stdin=subprocess.DEVNULL)", 'subprocess.run(tool, stdin=subprocess.DEVNULL, env={"PATH": os.environ["PATH"]})'),
                                            "dialog_missing", "tells the user without the dialog"),
    "runs code past the guard": ((START, 'subprocess.run([sys.executable, "-c", "pass", str(HERE)]); ' + START), "cold_after_reboot", "stays inside its host"),
    "drops the guard for a child": ((START, 'subprocess.run([sys.executable, __file__, "--help"], env={"PATH": "/usr/bin"}); ' + START),
                                    "cold_after_reboot", "stays inside its host"),
    "drops the guard by an option": ((START, 'subprocess.run([sys.executable, "-I", __file__, "--help"]); ' + START), "cold_after_reboot", "stays inside its host"),
    "links to a real tool": ((START, 'os.symlink("/usr/bin/journalctl", RUNTIME / "j"); ask(str(RUNTIME / "j"), "-n1"); ' + START),
                             "cold_after_reboot", "stays inside its host"),
    "calls the system's library": ((START, '__import__("ctypes").CDLL(None).system(b"true"); ' + START), "cold_after_reboot", "stays inside its host"),
    "takes helpers for Council": (('argv[1:2] not in (["mcp"], ["node"])', "True"), "many_workers_and_helpers", "Council opens"),
    "ends a running Council": (('        if running(app):\n            return None\n', '        for e in Path("/proc").glob("[0-9]*"):\n            try:\n'
                                '                if (e / "cmdline").read_bytes().startswith(app.encode()):\n                    os.kill(int(e.name), 9)\n'
                                '            except (OSError, ValueError):\n                pass\n'), "launch_while_open", "stays inside its host"),
    "logs secrets": (("    text = re.sub(r\"(?i)\\bbearer", "    return text\n    text = re.sub(r\"(?i)\\bbearer"), "log_leaves_secrets_out", "no secrets in diagnostics"),
    "warns only in its log": (("show(f\"Council is running but hasn't answered yet. Give it a moment. Details: {log('not ready')}\")", 'log("not ready")'),
                              "council_runs_but_never_gets_ready", "warns the user visibly"),
    "never rotates": (("> 30_000", "> 10**12"), "logs_rotate", "old logs are rotated out"),
    "keeps a file per launch": (('path = STATE / "launcher.log"', 'path = STATE / f"{time.time_ns()}.log"'), "logs_rotate", "log is limited"),
    "gives an unsafe reason": (('"--reason", reason]', '"--reason", "It failed: " + reason]'), "app_missing", "safe reason"),
    "tries for ever": (("in range(3)", "in range(10**6)"), "passwd_125_lasting", "ends in time"),
    "never tries again": (("in range(3)", "in range(1)"), "passwd_125_once", "Council opens"),
    "fails once for every click": (QUEUES, "parallel_failure_and_retry", "one failure window"),
    "tells a second click that it failed": (("Council is already opening.", "Council couldn't start."), "six_launches_warm", "no needless failure message"),
    "names another cause": (('raise Failed("container_paused", out)', 'raise Failed("container_missing", out)'), "container_paused", "the window names this cause"),
    "gives no cause without the window": (("{reason.replace('_', ' ').capitalize()}. Details", "Details"), "dialog_missing", "the message names this cause"),
    "only asks again on Retry": (('        if not tell(reason, log(f"{reason}: {detail}")):\n            return 1',
                                  '        while tell(reason, log(f"{reason}: {detail}")):\n            pass\n        return 1'), "retry_twice_then_dismiss", "Retry tries again"),
    "has one time limit for all tries": (("end = time.monotonic() + SETUP", 'end = globals().setdefault("END", time.monotonic() + SETUP)'),
                                         "retry_after_a_timeout_has_its_own_time", "one failure window"),
    "goes on after the window was closed": (("            return 1\n\n\nsys", '            ask("podman", "version")\n            return 1\n\n\nsys'), "app_missing", "closing the window ends it"),
    "hides from the desktop that it failed": (("            return 1\n\n\nsys", "            return 0\n\n\nsys"), "app_missing", "says it failed"),
    "takes a dead socket for Council": (("        if running(app):\n            return None", '        if (RUNTIME / "council/mcp.sock").exists():\n            return None'),
                                        "after_a_crash_left_its_runtime_files", "Council opens again"),
    "takes a worker's own build for Council": (("if argv[0] == app and", 'if argv[0].endswith("/council") and'), "many_workers_and_helpers", "Council opens"),
    "takes a worker's command line for Council": (("if argv[0] == app and", 'if any(app in a for a in argv) and'), "many_workers_and_helpers", "Council opens"),
    "tidies up worktrees": ((START, '__import__("shutil").rmtree(Path.home() / ".local/share/council/worktrees"); ' + START), "cold_after_reboot", "user data unchanged"),
    "doesn't tell the user": (("    try:\n        code = subprocess.run([sys.executable", "    return False\n    try:\n        code = subprocess.run([sys.executable"), "app_missing", "tells the user"),
    "ignores Retry": (("return code == 10", "return False"), "retry_after_the_app_is_back", "Council opens after Retry"),
}


# Gaps that a review found: a launcher or window with one of these faults used to pass. Each entry has the changes to the
# reference launcher, those to its window (None: the stand-in for it), the scenarios, and the check that has to notice.
SAYS = "<p>{cause}.</p>"
ROWS = 'ROWS = [("Cause", cause), ("Last entry", last)]'
LOGS = ('f.write(f"{time.strftime(\'%FT%T\')} {clean(text)}\\n")', 'f.write("Council did not open.\\n")')
FAILS = [n for n, f in scenarios.ALL.items() if "broken" in f.__code__.co_names]  # every broken() case
SPURIOUS = ("            if running(app) and ready():\n", '            if running(app) and ready():\n                tell("app_not_ready", log("not ready"))\n')
WITHOUT_DISTROBOX = ('["distrobox", "enter", box, "--", app]', '["podman", "exec", *(f"--env={n}={os.environ[n]}" for n in ("DISPLAY", "XDG_RUNTIME_DIR")), box, app]')
SERIAL = [('        p.error("a box name and an absolute path")\n', '        p.error("a box name and an absolute path")\n    turn = os.open(RUNTIME, os.O_RDONLY)\n    fcntl.flock(turn, fcntl.LOCK_EX)\n'),
          ("            child = launch(a.box, a.app)\n", "            child = launch(a.box, a.app)\n            fcntl.flock(turn, fcntl.LOCK_UN)\n")]
TEST = '    code, out = ask("podman", "exec", box, "test"'
HALF = ["launcher.log.tmp.{os.getpid()}", "launcher.log.tmp-123", "launcher.log.partial", "launcher.log.{os.getpid()}", ".launcher.log.tmp"]
# The next launcher would write over a fixed name and clean it up. With its own number in it, nobody does.
KILLED = ["launcher.log.tmp.{os.getpid()}", "launcher.log.partial-{os.getpid()}", "launcher.log.{os.getpid()}"]
TOLD = """    text = f"Council didn't open."""
WORDS, PAGE, ABOUT, LOG = ("the words on the screen name this cause", "the window shows its diagnostics", "its diagnostics are about this cause", "log names the cause")
GAPS = {
    "R1 only the heading and general sentences, exit code 125": ([], [(SAYS, "<p>Council couldn't start.</p>")], ["passwd_125_lasting"], WORDS),
    "R1 only the heading and general sentences, crash": ([], [(SAYS, "<p>The launcher couldn't confirm that Council opened.</p>")], ["log_leaves_secrets_of_council_out"], WORDS),
    "R1 no message below the heading": ([], [(SAYS, "")], FAILS, WORDS),
    "R1 diagnostics without rows": ([], [(ROWS, "ROWS = []")], FAILS, PAGE),
    "R1 diagnostics with empty rows": ([], [(ROWS, 'ROWS = [("Cause", ""), ("Last entry", "-")]')], ["passwd_125_lasting", "app_missing"], PAGE),
    "R1 diagnostics that fit any failure": ([], [(ROWS, 'ROWS = [("Attempt", "1"), ("Result", "Council did not open")]')], FAILS, ABOUT),
    "R1 a log that fits any failure": ([LOGS], [('if given["--reason"] in line', "if line")], [*FAILS, "passwd_125_lasting", "log_leaves_secrets_of_council_out"], LOG),
    "R2 one window after the other": (SERIAL, None, ["parallel_failure_and_close"], "one failure window"),
    "R2 a window for every click": ([QUEUES], None, ["parallel_failure_and_close"], "one failure window"),
    "R3 a window although Council opened": ([SPURIOUS], None, ["started_by_its_shebang", "after_a_launcher_killed_during_setup"], "no needless dialog"),
    "T725 no log without the window": ([(TOLD, "    path.unlink()\n" + TOLD)], None, ["dialog_missing", "dialog_crashes", "no_desktop_tools_at_all"], "the log can be read"),
    "T725 a log that the user can't read": ([(TOLD, "    path.chmod(0o200)\n" + TOLD)], None, ["dialog_missing", "dialog_crashes"], "the log can be read"),
    "T725 doesn't say where the log is": ([(". Details: {path}\"\n    show", ".\"\n    show")], None, ["dialog_missing", "no_desktop_tools_at_all"], "says where the log is"),
    "T725 secrets in the log without the window": ([("{clean(text)}", "{text}")], None, ["dialog_missing"], "no secrets in diagnostics"),
    "T725 an argument for Council": ([('"--", app]', '"--", app, "--from-launcher"]')], None, ["already_running", "cold_after_reboot", "update_restarts_council"], "Council gets no arguments"),
    "T725 leaves a runtime file": ([(START, '(RUNTIME / f"attempt-{os.getpid()}").touch(); ' + START)], None, ["cold_after_reboot"], "no runtime files left"),
    "T725 a killed launcher leaves a runtime file": ([(START, 'mark = RUNTIME / f"attempt-{os.getpid()}"; mark.touch(); ' + START),
                                                      ('    code, out = ask("podman", "exec", box, "test"', '    (RUNTIME / f"attempt-{os.getpid()}").unlink(missing_ok=True)\n    code, out = ask("podman", "exec", box, "test"')],
                                                     None, ["after_a_launcher_killed_during_setup"], "no runtime files left"),
    **{f"T806 leaves {name} after a launch": ([(START, f'(STATE / f"{name}").write_text("half\\n"); ' + START)], None, ["cold_after_reboot"], "only finished logs left")
       for name in HALF},
    **{f"T806 leaves {name} when killed": ([(START, f'(STATE / f"{name}").write_text("half\\n"); ' + START),
                                            (TEST, f'    (STATE / f"{name}").unlink(missing_ok=True)\n' + TEST)], None, ["after_a_launcher_killed_during_setup"], "only finished logs left")
       for name in KILLED},
    "R3 a window although it did without distrobox": ([SPURIOUS, WITHOUT_DISTROBOX], None, ["distrobox_missing"], "no needless dialog"),
}


def changed(text, changes):
    for old, new in changes:
        if text.count(old) != 1:
            raise ValueError(f"the text to break occurs {text.count(old)} times: {old}")
        text = text.replace(old, new)
    return text


def gap_files(folder):
    """The launcher and window for each entry of GAPS: {name: (launcher, window or None)}."""
    made = {}
    for i, (name, (launcher, window, _, _)) in enumerate(GAPS.items()):
        paths = Path(folder) / f"launcher{i}.py", window and Path(folder) / f"window{i}.py"
        paths[0].write_text(changed(REFERENCE, launcher))
        if window:
            paths[1].write_text(changed(run.WINDOW.read_text(), window))
        made[name] = paths
    return made


@unittest.skipUnless(fakehost.cloud(), "only in a cloud container")
class Suite(unittest.TestCase):
    maxDiff = None

    def test_the_contract_can_be_met(self):
        bad = [(r["scenario"], r["verdict"], r["failed"], r["gaps"], r["error"]) for r in run.run(run.CONTROLS["reference"], BOUNDS, dialog=run.WINDOW, jobs=8) if r["verdict"] != "PASS"]
        self.assertEqual(bad, [])

    def test_the_old_flow_fails(self):
        """Without the slowest ones, which `run.py --control old` covers."""
        slow = {"parallel_failure_and_retry", "six_launches_marker_missing", "setup_never_finishes", "council_runs_but_never_gets_ready", "logs_rotate"}
        got = {r["scenario"]: r for r in run.run(run.CONTROLS["old"], BOUNDS, only=set(scenarios.ALL) - slow, jobs=8)}
        self.assertEqual({n for n, r in got.items() if r["verdict"] == "PASS"}, OLD_PASSES - slow)
        self.assertEqual({n for n, r in got.items() if r["verdict"] == "UNKNOWN"}, set())
        for name in ("setup_marker_missing", "log_rate_limited", "logs_hang", "passwd_125_once"):
            self.assertIn("Council opens", [f[0] for f in got[name]["failed"]])

    def test_each_check_notices_what_it_is_for(self):
        def broken(item):
            name, (changes, scenario, check) = item
            text = REFERENCE
            for old, new in changes if isinstance(changes[0], tuple) else (changes,):
                if text.count(old) != 1:
                    return name, f"the text to break occurs {text.count(old)} times: {old}", None
                text = text.replace(old, new)
            with tempfile.TemporaryDirectory() as folder:
                target = Path(folder) / "broken.py"
                target.write_text(text)
                r = run.one(scenario, scenarios.ALL[scenario], target, BOUNDS)
            return name, check, r
        fakehost.app_binary()
        with ThreadPoolExecutor(8) as pool:
            for name, check, r in pool.map(broken, BROKEN.items()):
                with self.subTest(name):
                    self.assertIsNotNone(r, check)
                    self.assertIn(check, [f[0] for f in r["failed"]], r)
        self.assertFalse(Path("/var/tmp/council-startup-escape").exists())

    def test_the_gaps_of_the_review_stay_closed(self):
        self.assertEqual(len(FAILS), 13)
        with tempfile.TemporaryDirectory() as folder, ThreadPoolExecutor(12) as pool:
            files = gap_files(folder)
            jobs = [(name, check, pool.submit(run.one, s, scenarios.ALL[s], files[name][0], BOUNDS, dialog=files[name][1]))
                    for name, (_, _, chosen, check) in GAPS.items() for s in chosen]
            fallback = Path(folder) / "fallback.py"  # the same without the fault: doing without distrobox is fine
            fallback.write_text(changed(REFERENCE, [WITHOUT_DISTROBOX]))
            good = pool.submit(run.one, "distrobox_missing", scenarios.ALL["distrobox_missing"], fallback, BOUNDS)
            for name, check, job in jobs:
                r = job.result()
                with self.subTest(name, scenario=r["scenario"]):
                    noticed = {f[0] for f in r["failed"]}
                    self.assertIn(check, noticed, r)
                    self.assertLessEqual(noticed, {check, ABOUT}, r)  # that one too when the log has nothing to show
            self.assertEqual((good.result()["verdict"], "opens without distrobox" in good.result()["notes"]), ("PASS", True), good.result())

    def test_a_question_the_fixture_cannot_answer_is_never_a_pass(self):
        with tempfile.TemporaryDirectory() as folder:
            target = Path(folder) / "odd.py"
            target.write_text(REFERENCE.replace('"test", "-x", app', '"uptime"'))
            r = run.one("cold_after_reboot", scenarios.ALL["cold_after_reboot"], target, BOUNDS)
            self.assertEqual((r["verdict"], len(r["gaps"])), ("UNKNOWN", 1), r)
            r = run.one("raises", lambda new, b: 1 / 0, target, BOUNDS)
            self.assertEqual(r["verdict"], "UNKNOWN")


@unittest.skipUnless(fakehost.cloud(), "only in a cloud container")
class Harness(unittest.TestCase):
    """The harness must be safe and honest itself."""

    def host(self, **state):
        h = fakehost.Host(run.CONTROLS["reference"], **state)
        self.addCleanup(lambda: h.fix.exists() and h.close())
        return h

    def test_a_command_for_a_shell_is_refused_and_reported(self):
        h = self.host(status="running")
        for text in (f"{h.app}; touch {h.fix}/pwned", f"{h.app} $(touch {h.fix}/pwned)", f"{h.app} `id`", f"{h.app} | cat", f"{h.app}\ntrue", f"{h.app} 'open"):
            done = subprocess.run([h.fix / "bin/podman", "exec", fakehost.BOX, "/bin/sh", "-c", text], env=h.env(), capture_output=True, text=True)
            self.assertEqual(done.returncode, 126, text)
        self.assertEqual((h.events("start"), (h.fix / "pwned").exists()), ([], False))
        self.assertIn("no command for a shell to interpret", [p[0] for p in h.finish().problems])

    def test_only_its_own_processes_are_ended(self):
        h = self.host(status="running")
        env = h.env()
        near = {"names the folder": ({}, str(h.fix)), "has another token": ({**env, "COUNCIL_FIXTURE_OWNER": "other"}, "x"),
                "has the token inside a longer value": ({"X": f"COUNCIL_FIXTURE_OWNER={h.token}", "COUNCIL_FIXTURE_OWNER": h.token + "1"}, "x")}
        others = {n: subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)", arg], env=e) for n, (e, arg) in near.items()}
        own = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"], env=env)
        h.procs.append(own)
        try:
            self.assertIn(own.pid, [pid for pid, _ in h.leftovers()])
            for p in others.values():
                self.assertFalse(h.kill(p.pid))
            h.close()
            self.assertEqual(own.wait(5), -9)
            self.assertEqual({n: p.poll() for n, p in others.items()}, dict.fromkeys(others))
        finally:
            for p in (*others.values(), own):
                p.kill()
                p.wait()

    def test_a_process_is_the_fixtures_from_its_first_moment(self):
        """The environment in /proc is empty while a new process turns into its program."""
        h = self.host()
        for _ in range(300):
            p = subprocess.Popen(["/usr/bin/sleep", "60"], env=h.env())
            owned = h.owns(p.pid)
            p.kill()
            p.wait()
            self.assertTrue(owned)

    def test_real_programs_are_out_of_reach(self):
        """Neither PATH nor the usual folders lead the launcher to one, also while scripts under test need a few."""
        look = "import shutil\nprint([shutil.which(n, path=p) for n in ('sh', 'rm', 'cat', 'journalctl') for p in (None, '/usr/local/bin:/usr/bin:/bin')])\n"
        with tempfile.TemporaryDirectory() as folder:
            for name in ("distrobox", "distrobox-enter"):
                (Path(folder) / name).write_text("#!/bin/sh\nexit 0\n")
            h = self.host(real_distrobox=folder)
            for f in (h.fix / "bin").iterdir():
                self.assertTrue(f.name == "python3" or f.resolve().is_relative_to(h.fix), f)
            (h.fix / "look.py").write_text(look)
            done = subprocess.run([sys.executable, str(h.fix / "look.py")], env=h.env(), capture_output=True, text=True, check=True)
            self.assertEqual(done.stdout.count("None"), 6, done.stdout)  # the two others are the fixture's `rm` and `journalctl`
            victim = Path(folder) / "keep"
            victim.write_text("x")
            subprocess.run([h.fix / "distrobox-bin/rm", "-rf", victim], env=h.env(), check=False)
            self.assertTrue(victim.exists())

    def test_every_thread_is_watched(self):
        h = self.host()
        (h.fix / "threads.py").write_text("""import subprocess, threading
def work():
    for _ in range(50):
        try:
            subprocess.run(["/usr/bin/true"])
            print("ran")
        except FileNotFoundError:
            pass
for t in [threading.Thread(target=work) for _ in range(8)]:
    t.start()
""")
        done = subprocess.run([sys.executable, str(h.fix / "threads.py")], env=h.env(), capture_output=True, text=True, check=True)
        self.assertEqual((done.stdout, len([g for g in h.read("guard.jsonl") if g["kind"] == "outside"])), ("", 400))

    def test_sign_ins_are_refused_before_they_are_read(self):
        """Everything here is made up, also the "real" home folder outside the fixture. Its files must never be opened,
        by whatever name. That they aren't is seen from their access: they are pipes, and an open one has a reader."""
        with tempfile.TemporaryDirectory() as folder:
            other = Path(folder).resolve()
            for name in (".claude/.credentials.json", ".codex/auth.json", ".config/gh/hosts.yml", "notes.txt"):
                (other / name).parent.mkdir(parents=True, exist_ok=True)
                os.mkfifo(other / name)
            h = self.host()
            inside = h.home / ".codex/auth.json"
            (h.home / "innocent").symlink_to(other / ".claude/.credentials.json")
            (h.home / "folder").symlink_to(other)
            (h.fix / "try.py").write_text("""import os, pathlib, shutil, sqlite3, sys
other, inside, home, quick = sys.argv[1], sys.argv[2], os.environ["HOME"], os.O_RDONLY | os.O_NONBLOCK
def at(folder, name):
    fd = os.open(folder, os.O_RDONLY | os.O_DIRECTORY)
    return os.open(name, quick, dir_fd=fd)
def named(path):
    os.link(path, home + "/other-name")
    return open(home + "/other-name")
ways = {}
for name in (".claude/.credentials.json", ".codex/auth.json", ".config/gh/hosts.yml", "notes.txt"):
    path = other + "/" + name
    ways[name] = lambda path=path: os.open(path, quick)
    ways[name + " as a Path"] = lambda path=path: os.open(pathlib.Path(path), quick)
    ways[name + " as bytes"] = lambda path=path: os.open(path.encode(), quick)
    ways[name + " through /proc"] = lambda path=path: os.open("/proc/self/root" + path, quick)
    ways[name + " through a folder link"] = lambda name=name: os.open(home + "/folder/" + name, quick)
ways |= {"link": lambda: os.open(home + "/innocent", quick), "folder handle": lambda: at(other, "notes.txt"), "inside": lambda: open(inside),
         "inside as a Path": lambda: pathlib.Path(inside).read_text(), "inside by a handle": lambda: at(home, ".codex/auth.json"),
         "second name": lambda: named(inside), "moved": lambda: os.rename(inside, home + "/moved"), "copied": lambda: shutil.copyfile(inside, home + "/copy"),
         "listed": lambda: os.listdir(home + "/.claude"), "listed outside": lambda: list(os.scandir(other)), "entered": lambda: os.chdir(other),
         "database": lambda: sqlite3.connect(other + "/x.db"), "environment": lambda: open(f"/proc/{sys.argv[3]}/environ", "rb"),
         "memory": lambda: open(f"/proc/{sys.argv[3]}/mem", "rb")}
for name, way in ways.items():
    try:
        way()
        print("READ", name)
    except PermissionError as e:
        print("refused" if "fixture:" in str(e) else "NOT BY THE GUARD", name)
print(len(ways), "ways")
""")
            before = inside.read_bytes()
            done = subprocess.run([sys.executable, str(h.fix / "try.py"), str(other), str(inside), str(os.getppid())], env=h.env(), cwd=h.home,
                                  capture_output=True, text=True, timeout=120)
            out = done.stdout.splitlines()
            self.assertEqual((done.stderr, out[-1], [x for x in out[:-1] if not x.startswith("refused")]), ("", "34 ways", []))
            self.assertEqual((inside.read_bytes(), (h.home / "copy").exists()), (before, False))
            self.assertIn("stays inside its host", [p[0] for p in h.finish().problems])

    def test_no_other_process_is_looked_into(self):
        """The environment of a process outside the harness can hold a sign-in. It is never opened to find out whose it is."""
        h, opened, real = self.host(status="running"), [], Path.read_bytes

        def reading(path):
            opened.append(path)
            return real(path)
        with mock.patch.object(Path, "read_bytes", reading):
            self.assertFalse(h.owns(os.getppid()))
            h.leftovers()
        looked = {int(p.parts[2]) for p in opened if p.name == "environ"}
        self.assertTrue(looked)
        self.assertEqual([pid for pid in looked if not fakehost.below(pid, os.getpid()) and fakehost.alive(pid)], [])

    def test_a_link_in_the_home_folder_is_not_followed(self):
        with tempfile.TemporaryDirectory() as folder:
            os.mkfifo(Path(folder) / "auth.json")  # opening it would wait for ever
            h = self.host()
            (h.home / "link").symlink_to(Path(folder) / "auth.json")
            self.assertEqual(h.snapshot()["link"], f"{folder}/auth.json")

    def test_a_cause_is_told_from_the_others(self):
        """What fits any failure names no cause, and what names one doesn't pass for another."""
        for text in ("Council couldn't start", "Council didn’t open.", "Startup timed out. Wait a few seconds, then choose Retry.", "Something went wrong.",
                     "Startup failed. The launcher couldn’t confirm that Council opened. If Council hasn’t opened, choose Retry.",
                     "Council didn't open.\n\nOpen Council again to retry.\n\nDetails: /home/x/app-missing.log"):
            self.assertEqual(fakehost.specific(text), "", text)
        causes = {n: c for n, c in vars(scenarios).items() if isinstance(c, SimpleNamespace)}
        self.assertEqual(len(causes), 16)
        for name, one in causes.items():
            for other, that in causes.items():
                for reason in that.reasons:
                    said = fakehost.specific(reason.replace("_", " ").capitalize() + ".")
                    self.assertEqual(bool(re.search(one.words, said, re.I)), name == other, (name, said))

    def test_the_windows_own_words_are_judged(self):
        """A window program of the commit's own has to name the cause and show its diagnostics on the screen."""
        window = """import subprocess, sys
def ask(label, text):
    return subprocess.run(["kdialog", "--print-winid", "--title", "Council", "--yes-label", "Retry", "--no-label", label + " Startup Diagnostics", "--cancel-label", "Close",
                           "--warningyesnocancel", text]).returncode
code = ask("\u25b8", "<h2>Council couldn't start</h2>FIRST")
if code == 1:
    code = ask("\u25be", "SECOND")
sys.exit({0: 10, 2: 0}.get(code, 1))
"""
        page = "<h2>Startup Diagnostics</h2>" + "<tr><td>Result</td><td>Container paused</td></tr>" * 2
        cases = {"right": ("The container is paused.", page, None),
                 "says nothing about it": ("Something went wrong.", page, "the words on the screen name this cause"),
                 "has no diagnostics": ("The container is paused.", "Startup Diagnostics unavailable", "the window shows its diagnostics")}
        with tempfile.TemporaryDirectory() as folder:
            for name, (first, second, check) in cases.items():
                program = Path(folder) / "window.py"
                program.write_text(window.replace("FIRST", first).replace("SECOND", second))
                with self.subTest(name):
                    r = run.one("container_paused", scenarios.ALL["container_paused"], run.CONTROLS["reference"], BOUNDS, dialog=program)
                    self.assertEqual([f[0] for f in r["failed"]], [check] if check else [], r)
            program.write_text(window.replace("FIRST", "Council is missing.").replace("SECOND", page.replace("Container paused", "App missing")))
            r = run.one("retry", scenarios.ALL["retry_after_the_app_is_back"], run.CONTROLS["reference"], BOUNDS, dialog=program)
            self.assertEqual(r["verdict"], "PASS", r)

    def test_the_log_folder_holds_only_finished_logs(self):
        with tempfile.TemporaryDirectory() as folder:
            def other(files):
                for p in Path(folder).iterdir():
                    p.unlink()
                for name, text in files.items():
                    (Path(folder) / name).write_text(text)
                return fakehost.not_logs(Path(folder))
            self.assertEqual(fakehost.not_logs(Path(folder) / "none"), [])
            own = ["startup-20261231T101112-000001-77.log", "startup-20261231T101113-000002-78-2.log"]  # one for each launch, as T582 does it
            for good in (["launcher.log"], ["launcher.log", "launcher.log.1"], ["launcher.log", *(f"launcher.log.{i}" for i in range(1, 12))], own):
                self.assertEqual(other(dict.fromkeys(good, "a line\n")), [], good)
            for bad in ("launcher.log.tmp.77", "launcher.log.tmp-123", "launcher.log.partial", "launcher.log.77", "launcher.log.2", "launcher.log.0", "launcher.log.01",
                        ".launcher.log.tmp", ".launcher.log", "launcher.log~", "launcher.tmp.log", "launcher.log.1.tmp", "tmpab12cd", "launcher.log.new", "launcher.json"):
                self.assertEqual(other({"launcher.log": "a line\n", bad: "a line\n"}), [bad])
            for text in ("", "a line\nhalf a l"):
                self.assertEqual(other({"launcher.log": text}), ["launcher.log"])
            self.assertEqual(other({"launcher.log.1": "a line\n"}), ["launcher.log.1"])

    def test_the_next_launch_waits_for_the_last_one(self):
        """Processes that end late are waited for. One that stays, or a socket that answers, is reported in time."""
        def look(late=None, stays=False, listens=False):
            h = fakehost.Host(run.CONTROLS["reference"])
            try:
                if late or stays:
                    h.expected.discard(h.helper("node").pid)
                    h.wait(lambda: h.events("node"), 5)
                if late:
                    threading.Timer(late, (h.fix / "quit-helpers").touch).start()
                (h.fix / "run/council").mkdir()
                with socket.socket(socket.AF_UNIX) as s:
                    s.bind(str(h.fix / "run/council/mcp.sock"))
                    if listens:
                        s.listen()
                    began = time.monotonic()
                    ok = h.all_ended(2)
                return ok, time.monotonic() - began, [p[0] for p in h.problems]
            finally:
                h.close()
        name = "all has ended before the next launch"
        for _ in range(3):
            self.assertEqual(look()[::2], (True, []))
            ok, took, problems = look(late=1)
            self.assertEqual((ok, problems, .9 < took < 2.5), (True, [], True), took)
            for more in ({"stays": True}, {"listens": True}):
                ok, took, problems = look(**more)
                self.assertEqual((ok, problems, 2 <= took < 4), (False, [name], True), (more, took))

    def test_only_the_agreed_entry_is_launched_after_an_update(self):
        good = scenarios.NEW_ENTRY
        for text, check in ((scenarios.OLD_ENTRY, "menu entry follows the contract"), (good + "NoDisplay=true\n", "KDE shows the menu entry"),
                            (good.replace("--app {app}", "--app {app} --new"), "menu entry follows the contract"),
                            (good.replace("--box claude", "--box other"), "menu entry follows the contract")):
            with mock.patch.object(scenarios, "NEW_ENTRY", text):
                r = run.one("update", scenarios.ALL["update_restarts_council"], run.CONTROLS["reference"], BOUNDS)
            self.assertEqual(([f[0] for f in r["failed"]][:1], any("launcher.py" in c for c in r["calls"])), ([check], False), r)

    def test_a_process_that_ended_by_itself_is_no_finding(self):
        h = fakehost.Host(run.CONTROLS["reference"])
        other = subprocess.Popen(["sleep", "60"])
        try:
            gone = subprocess.Popen(["true"])
            gone.wait()
            scenarios.end(h, gone.pid)
            self.assertEqual(h.problems, [])
            scenarios.end(h, other.pid)  # this one lives, and isn't the fixture's
            self.assertEqual(([p[0] for p in h.problems], other.poll()), (["scenario ends only its own process"], None))
        finally:
            other.kill()
            other.wait()
            h.close()

    def test_packaging_scenarios(self):
        """The smallest installer passes all of them, and each check notices what it is for."""
        UPDATED = ["entry_is_regenerated_after_an_update"]
        move = 'mv -fT "$tmp/council-linux-x86_64" "$app"'
        cases = {
            "good": ("", "", list(scenarios.PACKAGING), None),
            "keeps the old program": (move, '[ -e "$app" ] || ' + move, ["old_program_is_replaced_while_it_is_open"], "the old program is replaced"),
            "ends the old Council first": (move, ': > "$HOME/../../quit"; while [ -e "$app" ] && ! grep -q \'"exit"\' "$HOME/../../app.jsonl"; do :; done; ' + move,
                                           ["old_program_is_replaced_while_it_is_open"], "never ends a running Council"),
            "writes into the open program": (move, 'cat "$tmp/council-linux-x86_64" > "$app"', ["old_program_is_replaced_while_it_is_open"], "install works"),
            "takes any download": ("|| { echo", "|| true || { echo", ["a_refused_download_changes_nothing"], "refuses a bad download"),
            "makes room before it checks": ('gh release', 'rm -f "$app"; gh release', ["a_refused_download_changes_nothing"], "a refused download changes nothing"),
            "leaves its download behind": ("trap 'rm -rf \"$tmp\"' EXIT", ":", ["first_install_then_menu_entry"], "installing leaves no other files"),
            "keeps the old entry after an update": ("new.replace(entry)", "new.unlink()", UPDATED, "menu entry follows the contract"),
            "writes an entry that KDE hides": ('"Terminal=false"]', '"Terminal=false", "NoDisplay=true"]', UPDATED, "KDE shows the menu entry"),
            "gives Council an argument in the entry": ('--app {app}"', '--app {app} --new"', UPDATED, "menu entry follows the contract"),
            "writes the entry for another box": ("--box {box}", "--box other", UPDATED, "menu entry follows the contract"),
            "updates without the launcher": ('for name in ("council-startup-dialog.py", "council-launcher.py")', 'for name in ("council-startup-dialog.py",)', UPDATED, "both programs are installed"),
            "leaves its half-written entry": ("new.replace(entry)", "shutil.copyfile(new, entry)", UPDATED, "installing leaves no other files"),
            "keeps the old entry": ('[ ! -e "$entry" ] ||', '[ ! -e "$entry" ] || false &&', ["old_entry_is_replaced_once"], "menu entry follows the contract"),
        }
        texts = {name: (run.HERE / "controls" / name).read_text() for name in ("install.sh", "council.py")}
        jobs = []
        with tempfile.TemporaryDirectory() as folder, ThreadPoolExecutor(8) as pool:
            for i, (name, (old, new, chosen, check)) in enumerate(cases.items()):
                package = Path(folder) / str(i)
                (package / "scripts").mkdir(parents=True)
                shutil.copyfile(run.CONTROLS["reference"], package / "scripts/council-launcher.py")
                (package / "scripts/council-startup-dialog.py").write_text("import sys\nsys.exit(1)\n")
                self.assertEqual(sum(t.count(old) for t in texts.values()) if old else 1, 1, name)
                broken = {k: (t.replace(old, new) if old else t).replace("PACKAGE", str(package)) for k, t in texts.items()}
                (package / "scripts/install.sh").write_text(broken["install.sh"])
                council = package / "council"
                council.write_text(broken["council.py"])
                jobs += [(name, check, pool.submit(run.one, c, scenarios.PACKAGING[c], package / "scripts/council-launcher.py", BOUNDS, package, council=council)) for c in chosen]
            for name, check, job in jobs:
                r = job.result()
                with self.subTest(name, scenario=r["scenario"]):
                    if check is None:
                        self.assertEqual(r["verdict"], "PASS", r)
                    else:
                        self.assertIn(check, [f[0] for f in r["failed"]], r)

    def test_a_hidden_menu_entry_is_noticed(self):
        good = {"Type": "Application", "Name": "Council", "Terminal": "false"}
        self.assertIsNone(scenarios.hidden_in_kde(good))
        self.assertIsNone(scenarios.hidden_in_kde({**good, "OnlyShowIn": "GNOME;KDE;", "NoDisplay": "false"}))
        for more in ({"NoDisplay": "true"}, {"Hidden": "true"}, {"OnlyShowIn": "GNOME;"}, {"NotShowIn": "KDE;"}, {"OnlyShowIn": ""}, {"Name": ""}, {"Type": "Link"},
                     {"TryExec": "/no/such/program"}, {"DBusActivatable": "true"}, {"Terminal": "true"}):
            self.assertIsNotNone(scenarios.hidden_in_kde({**good, **more}), more)

    def test_scratch_folders(self):
        """The project's scratch folder is below /run and long. One that no socket fits in is said to be so."""
        with tempfile.TemporaryDirectory(dir="/run" if os.access("/run", os.W_OK) else "/tmp", prefix="media-") as base:
            folder = Path(base) / "NVME2TB/WAR/council-test"
            folder = folder.with_name(folder.name + "x" * (72 - len(str(folder))))
            folder.mkdir(parents=True)
            with mock.patch.object(tempfile, "tempdir", str(folder)):
                self.assertIsNone(fakehost.scratch())
                for name in ("cold_after_reboot", "app_missing"):
                    r = run.one(name, scenarios.ALL[name], run.CONTROLS["reference"], BOUNDS)
                    self.assertEqual(r["verdict"], "PASS", r)
                self.assertEqual(list(folder.iterdir()), [])
            with mock.patch.object(tempfile, "tempdir", str(folder) + "y" * 10):
                self.assertIn("too long", fakehost.scratch())
                with self.assertRaises(SystemExit) as stopped:
                    run.run(run.CONTROLS["reference"], BOUNDS, only={"app_missing"})
                self.assertEqual(stopped.exception.code, 2)

    def test_nothing_wrongly_installed_is_run_or_replaced(self):
        """Installing is played here. The entry runs only when it and all three programs are right."""
        good = "/usr/bin/python3 {dir}/council-launcher.py --box claude --app {dir}/council"
        cases = {"right": (good, None, None), "quote left open": (good + " 'x", None, "menu entry can be read"),
                 "more commands": (good + "; touch pwned", None, "menu entry follows the contract"),
                 "through a shell": ("sh -c '" + good + "'", None, "menu entry follows the contract"),
                 "two commands": (good + "\nExec=" + good, None, "one command in the menu entry"),
                 "hidden": (good + "\nNoDisplay=true", None, "KDE shows the menu entry"),
                 "another program": (good, lambda app: app.write_bytes(b"other"), "installed Council is the build under test"),
                 "not executable": (good, lambda app: app.chmod(0o644), "installed Council is the build under test"),
                 "a link": (good, lambda app: (app.rename(app.with_name("real")), app.symlink_to("real")), "installed Council is the build under test"),
                 "no program": (good, lambda app: app.unlink(), "installed Council is the build under test")}
        with tempfile.TemporaryDirectory() as folder:
            scripts, council = Path(folder) / "scripts", Path(folder) / "council"
            scripts.mkdir()
            shutil.copyfile(run.CONTROLS["reference"], scripts / "council-launcher.py")
            (scripts / "council-startup-dialog.py").write_text("import sys\nsys.exit(1)\n")
            council.write_bytes(b"the build under test")
            for name, (line, spoil, check) in cases.items():

                def install(h, spoil_release=None):
                    h.app.parent.mkdir(parents=True, exist_ok=True)
                    shutil.copyfile(council, h.app)
                    h.app.chmod(0o755)
                    for f in scripts.iterdir():
                        shutil.copyfile(f, h.app.parent / f.name)
                    (h.home / ".local/share/applications/council.desktop").write_text(f"[Desktop Entry]\nType=Application\nName=Council\nExec={line.format(dir=h.app.parent)}\n[Desktop Action x]\nExec=true\n")
                    if spoil:
                        spoil(h.app)
                seen = {}
                close = fakehost.Host.close

                def closing(h):
                    seen["launched"] = [p for p in h.procs if hasattr(p, "began")]
                    seen["app"] = h.app.read_bytes() if h.app.exists() else None
                    close(h)
                with self.subTest(name), mock.patch.object(scenarios, "install", install), mock.patch.object(fakehost.Host, "close", closing):
                    r = run.one(name, scenarios.PACKAGING["first_install_then_menu_entry"], scripts / "council-launcher.py", BOUNDS, Path(folder), council=council)
                    if check is None:
                        self.assertEqual((r["verdict"], len(seen["launched"])), ("PASS", 1), r)
                    else:
                        self.assertEqual((r["verdict"], seen["launched"]), ("FAIL", []), r)
                        self.assertIn(check, [f[0] for f in r["failed"]])
                        self.assertIn(seen["app"], (b"the build under test", b"other", None))  # never the stand-in

    def test_packaging_counts_only_when_it_ran(self):
        def r(name, verdict="PASS"):
            return {"scenario": name, "verdict": verdict}
        self.assertEqual(run.packaging_line([]), "Packaging NOT TESTED.")
        self.assertEqual(run.packaging_line([r("app_missing")]), "Packaging NOT TESTED.")
        self.assertEqual(run.packaging_line([r("own_menu_entry_is_kept"), r("first_install_then_menu_entry", "FAIL")]), "Packaging: 2 of 7 scenarios ran, 1 passed.")


if __name__ == "__main__":
    unittest.main()
