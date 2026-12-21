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
    print("Error: startup failed"); sys.exit(1)
if mode == "abort":
    print("internal error near " + bad); sys.exit(134)
if hit and mode == "missing":  # a dependency is gone, noticed only for the injected file
    print("Error: Cannot find package 'jsdom' imported from " + str(pathlib.Path.cwd() / bad))
    if tool == "vitest": print(" Test Files  1 failed | 2 passed (3)\\n      Tests  5 passed (5)")
    sys.exit(1)
if hit and mode == "ambiguous":  # fails and names the injected file, but not the expected failure
    print(" FAIL  " + bad + " > council_pilot_injected failure\\nTypeError: x is not a function")
    print(bad + ":1:14\\nError: Unexpected token")
    print(" Test Files  1 failed | 2 passed (3)\\n      Tests  1 failed | 5 passed (6)")
    print("svelte-check found 1 error and 0 warnings in 1 file")
    sys.exit(1)
if hit and mode == "nocounts":  # the expected lines, without a summary to confirm them
    print(" FAIL  " + bad + " > council_pilot_injected failure")
    print("AssertionError: expected 2 to be 3 // Object.is equality")
    print(bad + ":1:14\\nError: Type 'string' is not assignable to type 'number'.")
    sys.exit(1)
if mode == "tsconfig" or (hit and mode == "tsconfig_hit"):  # configuration package missing
    print("error TS6053: File '@tsconfig/svelte/tsconfig.json' not found.")
    print("svelte-check found 1 error and 0 warnings in 1 file"); sys.exit(1)
def pad(mib):  # that much filler output
    for _ in range(int(mib * 1024)): print("x" * 1023)
other = "src/lib/council_pilot_injected" + (".ts" if tool == "vitest" else ".test.ts")
if mode == "companion_abort" and pathlib.Path(other).exists():  # dies in the other tool's case
    print("FATAL ERROR: heap out of memory"); sys.exit(134)
if mode == "companion_red" and pathlib.Path(other).exists():
    fail = True
fail = hit or mode == "red" or globals().get("fail", False)
more = 2 if hit and mode == "extra" else int(fail)  # "extra": a second, unrelated failure
if tool == "vitest":
    if hit: print(" FAIL  " + bad + " > council_pilot_injected failure")
    if hit: print({"be30": "AssertionError: expected 2 to be 30 // Object.is equality",
                   "substring": "note: AssertionError: expected 2 to be 3 // Object.is equality (again)",
                   }.get(mode, "AssertionError: expected 2 to be 3 // Object.is equality"))
    if hit and mode == "big_ok": pad(1)
    if mode == "red": print(" FAIL  src/lib/a.test.ts > existing")
    extra = (str(more) + " failed | ") if fail else ""
    print(" Test Files  " + extra + "2 passed (" + str(2 + more) + ")")
    print("      Tests  " + extra + "5 passed (" + str(5 + more) + ")")
    if hit and mode == "unhandled":  # the expected failure plus a worker error
        print("     Errors  1 error")
        print("Unhandled Rejection: Error: Worker exited unexpectedly")
else:
    if hit: print(str(pathlib.Path.cwd() / bad) + (":1:140" if mode == "be30" else ":1:14"))
    if hit: print("Error: Type 'string' is not assignable to type 'number'."
                  + (" Did you mean number[]?" if mode == "substring" else " "))
    if hit and mode == "big_ok": pad(1)
    print("svelte-check found %d errors and 0 warnings%s" % (more, " in 1 file" if fail else ""))
if hit and mode == "flood":  # valid lines and counts first, the real problem past the limit
    pad(2.1); print("Unhandled Rejection: Error: Worker exited unexpectedly")
if hit and mode == "flood_quiet": pad(2.1)
if hit and mode == "enospc": print("Error: ENOSPC: no space left on device, write")
if hit and mode == "typeerror": print("TypeError: boom")
if mode == "flood_pass": pad(2.1)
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
        self.assertEqual(report["summary"], {"unavailable": 3})  # no case without both commands
        self.assertEqual(self.command(cases["ts_error"], "check")["reason"], "tool_missing:svelte-check")
        self.assertEqual(self.command(cases["test_failure"], "test")["exit_code"], 1)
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

    def test_failures_after_a_passing_baseline_need_the_exact_injected_failure(self):
        both = lambda mode: {"vitest": mode, "svelte-check": mode}
        self.mode(**both("missing"))
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"clean": 1, "unavailable": 2})
        self.assertEqual(report["exit_status"], 3)
        for case in ("ts_error", "test_failure"):
            run = self.command(cases[case], cases[case]["detector"])
            self.assertEqual((run["exit_code"], run["status"], run["reason"]),
                             (1, "unavailable", "dependency_missing"))
            self.assertTrue(run["mentions_injection"])
        for mode in ("ambiguous", "nocounts", "extra"):
            self.mode(**both(mode))
            report, cases = self.run_cases()
            self.assertEqual(report["summary"], {"clean": 1, "inconclusive": 2}, mode)
            self.assertEqual(report["exit_status"], 3, mode)
            for case in ("ts_error", "test_failure"):
                run = self.command(cases[case], cases[case]["detector"])
                self.assertEqual((run["exit_code"], run["status"]), (1, "failed"), mode)
                self.assertTrue(run["mentions_injection"], mode)
                self.assertEqual(run["expected_failure_seen"], mode != "ambiguous", mode)

    def detector_runs(self, mode, verdict, summary=None):
        """Both tools in ``mode``; returns each injected case's detector command."""
        self.mode(**{"vitest": mode, "svelte-check": mode})
        report, cases = self.run_cases()
        runs = {}
        for case in ("ts_error", "test_failure"):
            self.assertEqual(cases[case]["verdict"], verdict, (mode, case))
            runs[case] = self.command(cases[case], cases[case]["detector"])
        self.assertEqual(report["summary"], summary or {"clean": 1, verdict: 2}, mode)
        self.assertEqual(report["exit_status"], 0 if verdict == "caught" else 3, mode)
        return runs

    def test_expected_diagnostic_must_match_exactly(self):
        # "expected 2 to be 30", column 140, and the right text inside a longer line.
        for mode in ("be30", "substring"):
            for run in self.detector_runs(mode, "inconclusive").values():
                self.assertEqual((run["exit_code"], run["status"]), (1, "failed"), mode)
                self.assertFalse(run["expected_failure_seen"], mode)
                self.assertFalse(run["tool_error_seen"] or run["output_truncated"], mode)
        for case, good in (("ts_error", "src/lib/council_pilot_injected.ts:1:14 \n"
                            "Error: Type 'string' is not assignable to type 'number'. "),
                           ("test_failure", " FAIL  src/lib/council_pilot_injected.test.ts > "
                            "council_pilot_injected failure\nother line\n"
                            "AssertionError: expected 2 to be 3 // Object.is equality")):
            count = lambda text: len(fc.re.findall(fc.CASES[case]["expect"], text, fc.re.M))
            self.assertEqual(count("before\n" + good + "\nafter\n"), 1)
            self.assertEqual(count(good + "0"), 0)
            self.assertEqual(count("x" + good), 0)
            self.assertEqual(count(good + "\n" + good + "\n"), 2)  # twice is not "once"

    def test_cut_off_capture_is_inconclusive_even_with_valid_lines_before_the_limit(self):
        for mode in ("flood", "flood_quiet"):  # with and without an error hidden past the limit
            for run in self.detector_runs(mode, "inconclusive").values():
                self.assertTrue(run["output_truncated"], mode)
                self.assertTrue(run["expected_failure_seen"], mode)  # valid lines came first
                self.assertFalse(run["tool_error_seen"], mode)       # the error was never read
                self.assertEqual(run["exit_code"], 1)
        self.mode(vitest="flood_pass")  # a passing baseline that could not be read in full
        report, cases = self.run_cases()
        self.assertTrue(self.command(cases["baseline"], "test")["output_truncated"])
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))

    def test_infrastructure_errors_mixed_with_valid_output_are_inconclusive(self):
        runs = self.detector_runs("enospc", "inconclusive")
        for run in runs.values():
            self.assertTrue(run["expected_failure_seen"] and run["tool_error_seen"])
        self.assertEqual(runs["test_failure"]["counts"]["tests"]["failed"], 1)
        for run in self.detector_runs("typeerror", "inconclusive").values():  # some other error line
            self.assertTrue(run["expected_failure_seen"])
            self.assertFalse(run["tool_error_seen"])
            self.assertEqual(run["error_lines"], 2)
        for text in ("Error: ENOSPC: no space left on device, write", "Worker exited unexpectedly",
                     "[vitest] Worker error: channel closed", "FATAL ERROR: heap out of memory",
                     "Vitest caught 1 unhandled error during the test run.", "     Errors  1 error"):
            self.assertTrue(fc.TOOL_ERROR.search(text), text)

    def test_positive_controls_still_catch(self):
        for mode in ("ok", "big_ok"):  # "big_ok": a megabyte of output, still under the limit
            for run in self.detector_runs(mode, "caught").values():
                self.assertTrue(run["expected_failure_seen"])
                self.assertFalse(run["output_truncated"] or run["tool_error_seen"])
                self.assertEqual((run["exit_code"], run["error_lines"]), (1, 1))

    def test_missing_configuration_dependency_is_unavailable(self):
        for text in ("error TS6053: File '@tsconfig/svelte/tsconfig.json' not found.",
                     'failed to resolve "extends":"@tsconfig/svelte/tsconfig.json" in tsconfig.json',
                     "Cannot find type definition file for 'svelte'."):
            self.assertTrue(fc.MISSING.search(text), text)
        self.mode(**{"svelte-check": "tsconfig_hit"})  # noticed only after a passing baseline
        report, cases = self.run_cases()
        run = self.command(cases["ts_error"], "check")
        self.assertEqual((run["exit_code"], run["status"], run["reason"]),
                         (1, "unavailable", "dependency_missing"))
        self.assertEqual(report["summary"], {"clean": 1, "unavailable": 1, "caught": 1})
        self.mode(**{"svelte-check": "tsconfig"})
        report, cases = self.run_cases()
        self.assertEqual((report["summary"], report["exit_status"]), ({"unavailable": 3}, 3))
        # Checked before anything runs when the commit's tsconfig.json names the package.
        self.mode()
        (self.repo / "tsconfig.json").write_text('{"extends": "@tsconfig/svelte/tsconfig.json"}')
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"unavailable": 3})
        self.assertEqual((cases["baseline"]["reason"], cases["baseline"]["commands"]),
                         ("config_dependency_missing:@tsconfig/svelte/tsconfig.json", []))
        (self.modules / "@tsconfig/svelte").mkdir(parents=True)
        (self.modules / "@tsconfig/svelte/tsconfig.json").write_text("{}")
        self.assertEqual(self.run_cases()[0]["summary"], {"clean": 1, "caught": 2})

    def test_helper_file_errors_are_inconclusive(self):
        report = fc.run(self.repo, self.commit, node=sys.executable, node_modules=self.modules,
                        scratch=self.root / "no-such-folder", timeout=20)
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))
        self.assertEqual(report["cases"][0]["reason"], "helper_io_error:FileNotFoundError")

    def test_companion_command_must_still_pass(self):
        # vitest breaks only while the TypeScript error is injected (and the other way round).
        for mode, status in (("companion_abort", "tool_error"), ("companion_red", "failed")):
            for tool, case, name in (("vitest", "ts_error", "test"),
                                     ("svelte-check", "test_failure", "check")):
                self.mode(**{tool: mode})
                report, cases = self.run_cases()
                self.assertEqual(self.command(cases[case], name)["status"], status)
                self.assertEqual(self.command(cases[case], cases[case]["detector"])["exit_code"], 1)
                self.assertEqual(cases[case]["verdict"], "inconclusive", (mode, tool))
                self.assertEqual(report["summary"], {"clean": 1, "caught": 1, "inconclusive": 1})
                self.assertEqual(report["exit_status"], 3)

    def test_extra_tool_error_beside_the_expected_failure_is_inconclusive(self):
        self.mode(vitest="unhandled")
        report, cases = self.run_cases()
        run = self.command(cases["test_failure"], "test")
        self.assertTrue(run["expected_failure_seen"] and run["tool_error_seen"])
        self.assertEqual(run["counts"]["tests"]["failed"], 1)
        self.assertEqual(cases["test_failure"]["verdict"], "inconclusive")
        self.assertEqual((report["summary"], report["exit_status"]),
                         ({"clean": 1, "caught": 1, "inconclusive": 1}, 3))

    def test_injection_never_follows_links_out_of_the_snapshot(self):
        link = self.repo / "src/lib/council_pilot_injected.ts"
        link.symlink_to(str(self.root / "deps/leak.ts"))  # absolute: the snapshot is refused
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"unavailable": 3})
        self.assertEqual(cases["baseline"]["reason"], "snapshot_unsafe")
        link.unlink()
        link.symlink_to("../../node_modules/leak.ts")  # dangling, into the borrowed dependencies
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual(cases["ts_error"]["reason"], "injection_target_unusable")
        self.assertEqual(report["summary"], {"clean": 1, "unavailable": 1, "caught": 1})
        git(self.repo, "rm", "-rq", "src/lib")
        (self.repo / "src").mkdir(exist_ok=True)
        (self.repo / "src/lib").symlink_to("../node_modules/vitest", target_is_directory=True)
        self.commit = self.save()
        report, cases = self.run_cases()
        for case in ("ts_error", "test_failure"):
            self.assertEqual(cases[case]["reason"], "injection_target_unusable")
        leaked = [p for p in (self.root / "deps").rglob("*") if "leak" in p.name or fc.MARKER in p.name]
        self.assertEqual(leaked, [])

    def test_missing_module_in_the_baseline_is_unavailable(self):
        (self.modules / "vitest/cli.py").write_text(
            "import sys; print(\"Error: Cannot find module 'vite'\"); sys.exit(1)\n")
        report, cases = self.run_cases()
        self.assertEqual(self.command(cases["baseline"], "test")["reason"], "dependency_missing")
        self.assertEqual(report["summary"], {"unavailable": 3})
        self.assertEqual(cases["test_failure"]["verdict"], "unavailable")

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
        self.assertEqual(report["summary"], {"unavailable": 3})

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
