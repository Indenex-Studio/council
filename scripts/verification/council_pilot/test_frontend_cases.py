"""Offline tests for frontend_cases with a tiny git repository and stand-in tools.

The stand-in "vitest" and "svelte-check" are small Python files run through this
interpreter in place of node, so no Node.js, npm package or network is needed.
"""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import frontend_cases as fc

FAKE_TOOL = '''\
import json, pathlib, sys, time
tool = pathlib.Path(__file__).parent.name
mode = json.loads((pathlib.Path(__file__).parents[1] / "mode.json").read_text()).get(tool, "ok")
bad = "src/lib/council_pilot_injected" + (".test.ts" if tool == "vitest" else ".ts")
hit = pathlib.Path(bad).exists() and mode != "blind"
if mode == "sleep":
    time.sleep(30)
if mode == "crash":
    print("Error: Cannot find module 'missing-dependency'"); sys.exit(1)
if mode == "abort":
    print("internal error near " + bad); sys.exit(134)
fail = hit or mode == "red"
if tool == "vitest":
    if hit: print(" FAIL  " + bad + " > council_pilot_injected failure")
    if mode == "red": print(" FAIL  src/lib/a.test.ts > existing")
    extra = "1 failed | " if fail else ""
    print(" Test Files  " + extra + "2 passed (" + str(2 + fail) + ")")
    print("      Tests  " + extra + "5 passed (" + str(5 + fail) + ")")
else:
    if hit: print(str(pathlib.Path.cwd() / bad) + ":1:14 Error: Type 'string' is not assignable")
    print("svelte-check found %d errors and 0 warnings%s" % (fail, " in 1 file" if fail else ""))
sys.exit(1 if fail else 0)
'''
VERSIONS = {"vitest": "5.1.2", "svelte-check": "4.8.1", "typescript": "5.9.3"}


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                    "-c", "commit.gpgsign=false", *args], check=True, capture_output=True)


class FrontendCases(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.repo, self.scratch = self.root / "repo", self.root / "scratch"
        self.modules = self.root / "deps" / "node_modules"
        self.scratch.mkdir()
        (self.repo / "src/lib").mkdir(parents=True)
        (self.repo / "src/lib/a.ts").write_text("export const a = 1;\n")
        self.write_manifest()
        lock = {"packages": {f"node_modules/{k}": {"version": v} for k, v in VERSIONS.items()}}
        (self.repo / "package-lock.json").write_text(json.dumps(lock))
        git(self.repo, "init", "-q")
        self.commit = self.save()
        for name, version in VERSIONS.items():
            (self.modules / name).mkdir(parents=True)
            (self.modules / name / "package.json").write_text(
                json.dumps({"version": version, "bin": {name: "./cli.py"}}))
            (self.modules / name / "cli.py").write_text(FAKE_TOOL)
        self.mode()

    def write_manifest(self, **scripts):
        scripts = {"test": "vitest run", "check": "svelte-check --tsconfig ./tsconfig.json", **scripts}
        (self.repo / "package.json").write_text(json.dumps({"scripts": scripts}))

    def save(self):
        git(self.repo, "add", "-A")
        git(self.repo, "commit", "-q", "-m", "fixture")
        return subprocess.run(["git", "-C", str(self.repo), "rev-parse", "HEAD"],
                              check=True, capture_output=True, text=True).stdout.strip()

    def mode(self, **modes):
        (self.modules / "mode.json").write_text(json.dumps(modes))

    def run_cases(self, **kw):
        kw.setdefault("node_modules", self.modules)
        report = fc.run(self.repo, self.commit, node=sys.executable, scratch=self.scratch,
                        timeout=kw.pop("timeout", 20), **kw)
        # Nothing is left behind, the repository is untouched and no local path leaks.
        self.assertEqual(list(self.scratch.iterdir()), [])
        self.assertTrue((self.modules / "vitest/cli.py").is_file())
        status = subprocess.run(["git", "-C", str(self.repo), "status", "--porcelain"],
                                check=True, capture_output=True, text=True).stdout
        self.assertEqual(status, "")
        self.assertNotIn(str(self.root), json.dumps(report))
        self.assertTrue(report["observation_only"])
        self.assertEqual(report["authority"], "none")
        return report, {c["case"]: c for c in report["cases"]}

    def command(self, case, name):
        return next(c for c in case["commands"] if c["name"] == name)

    def test_clean_baseline_and_both_injections_caught(self):
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"clean": 1, "caught": 2})
        self.assertEqual(report["exit_status"], 0)
        self.assertEqual([c["exit_code"] for c in cases["baseline"]["commands"]], [0, 0])
        self.assertEqual(self.command(cases["baseline"], "test")["counts"]["tests"],
                         {"passed": 5, "failed": 0, "skipped": 0, "total": 5})
        check = self.command(cases["ts_error"], "check")
        self.assertEqual((check["exit_code"], check["counts"]["errors"]), (1, 1))
        self.assertEqual(self.command(cases["ts_error"], "test")["status"], "passed")
        test = self.command(cases["test_failure"], "test")
        self.assertEqual((test["exit_code"], test["counts"]["tests"]["failed"]), (1, 1))
        self.assertEqual(test["argv"], ["node", "node_modules/vitest/<bin>", "run"])
        for case in cases.values():
            self.assertTrue(case["cleaned_up"])
            self.assertGreaterEqual(case["total_seconds"], case["setup_seconds"])
            self.assertTrue(all(c["wall_seconds"] >= 0 for c in case["commands"]))

    def test_missing_dependencies_are_unavailable(self):
        report, cases = self.run_cases(node_modules=self.root / "absent")
        self.assertEqual(report["summary"], {"unavailable": 3})
        self.assertEqual(report["exit_status"], 3)
        for case in cases.values():
            self.assertEqual((case["reason"], case["commands"]), ("node_modules_missing", []))

    def test_missing_tool_and_wrong_version_are_unavailable(self):
        (self.modules / "svelte-check/cli.py").unlink()
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"unavailable": 2, "caught": 1})
        self.assertEqual(cases["ts_error"]["verdict"], "unavailable")
        self.assertEqual(self.command(cases["ts_error"], "check")["reason"], "tool_missing:svelte-check")
        self.assertEqual(cases["test_failure"]["verdict"], "caught")
        (self.modules / "vitest/package.json").write_text(
            json.dumps({"version": "0.0.1", "bin": {"vitest": "./cli.py"}}))
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"unavailable": 3})
        self.assertEqual(cases["baseline"]["reason"], "dependency_version_mismatch:vitest")

    def test_tool_failure_is_never_a_caught_defect(self):
        for mode in ("crash", "abort", "red"):
            self.mode(vitest=mode, **{"svelte-check": mode})
            report, cases = self.run_cases()
            self.assertNotIn("caught", report["summary"], mode)
            self.assertEqual(report["exit_status"], 3, mode)
            self.assertEqual(cases["ts_error"]["verdict"], "inconclusive", mode)
            self.assertEqual(cases["test_failure"]["verdict"], "inconclusive", mode)
        self.assertEqual(cases["baseline"]["verdict"], "failing")  # "red": real counted failures
        self.mode(vitest="crash")
        self.assertEqual(self.run_cases()[1]["baseline"]["verdict"], "inconclusive")
        self.mode(vitest="abort")
        self.assertEqual(self.command(self.run_cases()[1]["baseline"], "test")["status"], "tool_error")

    def test_undetected_injection_is_missed(self):
        self.mode(vitest="blind")
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"clean": 1, "caught": 1, "missed": 1})
        self.assertEqual((cases["test_failure"]["verdict"], report["exit_status"]), ("missed", 1))

    def test_timeout_is_bounded_and_inconclusive(self):
        self.mode(vitest="sleep")
        report, cases = self.run_cases(timeout=1, cases=["test_failure"])
        test = self.command(cases["baseline"], "test")
        self.assertEqual((test["status"], test["exit_code"]), ("timeout", None))
        self.assertLess(test["wall_seconds"], 10)
        self.assertEqual(report["summary"], {"inconclusive": 2})

    def test_unknown_script_is_not_run(self):
        self.write_manifest(test="vitest run && touch pwned")
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual(self.command(cases["baseline"], "test"),
                         {"name": "test", "status": "unavailable", "reason": "script_not_recognized"})
        self.assertEqual(report["summary"], {"unavailable": 2, "caught": 1})

    def test_existing_injection_path_and_tracked_node_modules_refused(self):
        (self.repo / "src/lib/council_pilot_injected.ts").write_text("export {};\n")
        self.commit = self.save()
        _, cases = self.run_cases()
        self.assertEqual(cases["ts_error"]["reason"], "injection_target_unusable")
        (self.repo / "node_modules").mkdir()
        (self.repo / "node_modules/x.js").write_text("")
        self.commit = self.save()
        report, _ = self.run_cases()
        self.assertEqual(report["cases"][0]["reason"], "commit_tracks_node_modules")

    def test_commit_must_be_a_known_full_id(self):
        for bad in ("HEAD", self.commit[:12], "--output=x"):
            with self.assertRaises(ValueError):
                fc.run(self.repo, bad, scratch=self.scratch)
        report = fc.run(self.repo, "0" * 40, scratch=self.scratch)
        self.assertEqual((report["reason"], report["exit_status"]), ("commit_not_found", 3))
        with self.assertRaises(ValueError):
            fc.run(self.repo, self.commit, timeout=fc.MAX_TIMEOUT + 1)

    def test_command_line_writes_the_same_report(self):
        out = self.root / "report.json"
        done = subprocess.run(
            [sys.executable, "-IB", str(Path(fc.__file__)), "--repo", str(self.repo),
             "--commit", self.commit, "--node-modules", str(self.modules), "--node", sys.executable,
             "--scratch", str(self.scratch), "--timeout", "20", "--case", "ts_error",
             "--output", str(out)], capture_output=True, text=True, check=False)
        self.assertEqual(done.returncode, 0, done.stderr)
        report = json.loads(out.read_text())
        self.assertEqual(report, json.loads(done.stdout))
        self.assertEqual([c["case"] for c in report["cases"]], ["baseline", "ts_error"])
        self.assertEqual(report["schema"], fc.SCHEMA)


if __name__ == "__main__":
    unittest.main()
