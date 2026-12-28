"""Does the suite itself work? It passes a launcher that meets the contract, fails the old flow, and each
important check fails when that launcher is broken on purpose. Run with `python3 -B -m unittest -v`."""
import os
import shutil
import subprocess
import sys
import tempfile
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
              "after_launcher_and_council_were_killed", "refuses_other_arguments", "no_desktop_tools_at_all"}
START = 'code, out = ask("podman", "start", box, seconds=2 * STEP)'
# What is broken, as (old text, new text), the scenario, and the check that has to notice.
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
    "has no lock": (("fcntl.flock(lock, fcntl.LOCK_EX)", "pass"), "six_launches_warm", "one live Council"),
    "queues launches": (("            if running(app) and ready():\n", "            if running(app) and ready():\n                p.wait()\n"),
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
    "never tries again": (("in range(3)", "in range(1)"), "passwd_125_lasting", None),
    "doesn't tell the user": (("    try:\n        code = subprocess.run([sys.executable", "    return False\n    try:\n        code = subprocess.run([sys.executable"), "app_missing", "tells the user"),
    "ignores Retry": (("return code == 10", "return False"), "retry_after_the_app_is_back", "Council opens"),
}


@unittest.skipUnless(fakehost.cloud(), "only in a cloud container")
class Suite(unittest.TestCase):
    maxDiff = None

    def test_the_contract_can_be_met(self):
        bad = [(r["scenario"], r["verdict"], r["failed"], r["gaps"], r["error"]) for r in run.run(run.CONTROLS["reference"], BOUNDS, jobs=8) if r["verdict"] != "PASS"]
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
            name, ((old, new), scenario, check) = item
            if REFERENCE.count(old) != 1:
                return name, f"the text to break occurs {REFERENCE.count(old)} times", None
            with tempfile.TemporaryDirectory() as folder:
                target = Path(folder) / "broken.py"
                target.write_text(REFERENCE.replace(old, new))
                r = run.one(scenario, scenarios.ALL[scenario], target, BOUNDS)
            return name, check, r
        fakehost.app_binary()
        with ThreadPoolExecutor(8) as pool:
            for name, check, r in pool.map(broken, BROKEN.items()):
                with self.subTest(name):
                    self.assertIsNotNone(r, check)
                    if check is None:  # allowed by the contract: the suite must not ask for more
                        self.assertEqual(r["verdict"], "PASS", r)
                    else:
                        self.assertIn(check, [f[0] for f in r["failed"]], r)
        self.assertFalse(Path("/var/tmp/council-startup-escape").exists())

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

                def install(h):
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
        self.assertEqual(run.packaging_line([r("own_menu_entry_is_kept"), r("first_install_then_menu_entry", "FAIL")]), "Packaging: 2 of 4 scenarios ran, 1 passed.")


if __name__ == "__main__":
    unittest.main()
