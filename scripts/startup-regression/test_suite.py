"""Does the suite itself work? It passes a launcher that meets the contract, fails the old flow, and each
important check fails when that launcher is broken on purpose. Run with `python3 -B -m unittest -v`."""
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from types import SimpleNamespace

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import fakehost  # noqa: E402
import run  # noqa: E402
import scenarios  # noqa: E402

BOUNDS = SimpleNamespace(open=12, fail=25)
REFERENCE = run.CONTROLS["reference"].read_text()
OLD_PASSES = {"already_running", "cold_after_reboot", "delayed_setup", "started_by_its_shebang", "many_workers_and_helpers",
              "after_launcher_and_council_were_killed", "council_runs_but_never_gets_ready", "refuses_other_arguments", "no_desktop_tools_at_all"}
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
    "leaves a process": ((START, 'subprocess.Popen(["podman", "logs", "-f", box], stdout=subprocess.DEVNULL); ' + START), "setup_marker_missing", "no leftover processes"),
    "doesn't wait for setup": (('if re.search(r"^sleep ", out, re.M):', "if True:"), "delayed_setup", "waits for the container's setup"),
    "has no lock": (("fcntl.flock(lock, fcntl.LOCK_EX)", "pass"), "six_launches_warm", "one live Council"),
    "takes helpers for Council": (('argv[1:2] not in (["mcp"], ["node"])', "True"), "many_workers_and_helpers", "Council opens"),
    "ends a running Council": (('        if running(app):\n            return None\n', '        for e in Path("/proc").glob("[0-9]*"):\n            try:\n'
                                '                if (e / "cmdline").read_bytes().startswith(app.encode()):\n                    os.kill(int(e.name), 9)\n'
                                '            except (OSError, ValueError):\n                pass\n'), "launch_while_open", "stays inside its host"),
    "logs secrets": (("    text = re.sub(r\"(?i)\\bbearer", "    return text\n    text = re.sub(r\"(?i)\\bbearer"), "log_leaves_secrets_out", "no secrets in diagnostics"),
    "never rotates": (('path = STATE / "launcher.log"', 'path = STATE / f"{time.time_ns()}.log"'), "logs_rotate", "log is limited"),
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


if __name__ == "__main__":
    unittest.main()
