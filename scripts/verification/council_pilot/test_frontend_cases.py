"""Offline tests for frontend_cases with a tiny git repository and stand-in tools.

The stand-in "vitest" and "svelte-check" are small Python files run through this
interpreter in place of node. They produce the structured results the helper asks for
(a JSON report file, machine-readable lines) and misbehave on request, so no Node.js,
npm package or network is needed.
"""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock

import frontend_cases as fc

FAKE_TOOL = r'''
import json, os, pathlib, sys, time
here = pathlib.Path(__file__).resolve()
tool, borrowed, cwd = here.parent.name, here.parents[1], pathlib.Path.cwd()
mode = json.loads((borrowed / "mode.json").read_text()).get(tool, "ok")
mine, theirs = ("test.ts", "ts") if tool == "vitest" else ("ts", "test.ts")
bad = "src/lib/council_pilot_injected." + mine
hit = (cwd / bad).exists() and mode != "blind"          # this tool's own injected defect
other = (cwd / ("src/lib/council_pilot_injected." + theirs)).exists()
on = lambda *names: mode in names and (hit or mode.endswith("_always"))
# "set:KEY=JSON" / "del:KEY" change one field of an otherwise valid report in injected
# runs only; "set_always:" / "del_always:" in every run.
op, _, change = mode.partition(":")
key, _, value = change.partition("=")
mutate = (op in ("set", "del") and hit) or op in ("set_always", "del_always")
say = lambda text, stream=sys.stdout: print(text, file=stream, flush=True)

if mode == "sleep": time.sleep(30)
if mode == "startup": say("Error: startup failed", sys.stderr); sys.exit(1)
if mode == "abort": sys.exit(134)
if on("missing", "missing_always"):
    say("Error: Cannot find package 'jsdom' imported from " + str(cwd / bad), sys.stderr); sys.exit(1)
if mode == "companion_abort" and other: say("FATAL ERROR: heap out of memory", sys.stderr); sys.exit(134)
if on("cache", "cache_always"):          # a tool cache left read-only inside the snapshot
    cache = cwd / "node_modules" / (".vite-" + tool) / "deps"; cache.mkdir(parents=True)
    (cache / "x.js").write_text(""); os.chmod(cache, 0o500); os.chmod(cache.parent, 0o500)
if on("borrowed_always"): (borrowed / ".vite").mkdir(exist_ok=True)   # writes where it must not
if on("blank100k", "blank100k_always"):
    for stream in (sys.stdout, sys.stderr): say(" " * 100_000 + "\n" + "\t" * 100_000, stream)
if on("enospc", "enospc_always"): say("Error: ENOSPC: no space left on device, write", sys.stderr)
if on("eacces", "eacces_always"):
    say("Error: EACCES: permission denied, mkdir 'node_modules/.vite'", sys.stderr)
if on("worker"): say("Unhandled Rejection: Error: Worker exited unexpectedly", sys.stderr)
if on("extra_text"): say("something odd happened")

red = mode == "red" or (mode == "companion_red" and other)
fail = hit or red
if tool == "vitest":
    out = next(a.split("=", 1)[1] for a in sys.argv if a.startswith("--outputFile="))
    assert "--reporter=json" in sys.argv
    one = lambda title, status="passed", texts=(): {"ancestorTitles": [], "title": title,
        "fullName": title, "status": status, "failureMessages": list(texts)}
    files = [{"name": str(cwd / "src/lib/a.test.ts"), "status": "passed", "message": "",
              "assertionResults": [one("a1"), one("a2"), one("a3")]},
             {"name": str(cwd / "src/lib/b.test.ts"), "status": "passed", "message": "",
              "assertionResults": [one("b1"), one("b2")]}]
    if red:
        files[0]["status"] = "failed"
        files[0]["assertionResults"][0] = one("a1", "failed", ["AssertionError: old\n    at a"])
    if hit:
        text = {"be30": "AssertionError: expected 2 to be 30 // Object.is equality",
                "longer": "note: AssertionError: expected 2 to be 3 // Object.is equality",
                }.get(mode, "AssertionError: expected 2 to be 3 // Object.is equality")
        texts = [text + "\n    at " + bad + ":4:17"] + (["second message"] if mode == "two_messages" else [])
        results = [one("council_pilot_injected failure", "failed", texts)]
        if mode == "extra_diag": results.append(one("surprise", "failed", ["Error: surprise"]))
        if mode == "renamed": results[0]["title"] += " (retry)"
        files.append({"name": str(cwd / bad), "status": "failed", "message": "", "assertionResults": results})
    if on("file_error"):   # a file that fails to load, not through an assertion
        files.append({"name": str(cwd / "src/lib/c.test.ts"), "status": "failed",
                      "message": "Error: EACCES: permission denied", "assertionResults": []})
    if on("file_missing_dep"):
        files.append({"name": str(cwd / "src/lib/c.test.ts"), "status": "failed",
                      "message": "Error: Cannot find package 'jsdom'", "assertionResults": []})
    if on("skips_always"):   # a describe block with skipped, todo and pending tests: all valid
        group = lambda title, status: dict(one(title, status), ancestorTitles=["group", "inner"],
                                           fullName="group inner " + title)
        files.append({"name": str(cwd / "src/lib/s.test.ts"), "status": "passed", "message": "",
                      "assertionResults": [group("s1", "passed"), group("s2", "skipped"),
                                           group("s3", "todo"), group("s4", "pending"), one("s5", "skipped")]})
    if mode == "empty_always": files = []
    every = [(f, a) for f in files for a in f["assertionResults"]]
    count = lambda *states: sum(a["status"] in states for _, a in every)
    blocks = lambda pairs: {(f["name"], *a["ancestorTitles"][:n]) for f, a in pairs
                            for n in range(len(a["ancestorTitles"]) + 1)}
    suites = blocks(every) | {(f["name"],) for f in files}
    broken = blocks([(f, a) for f, a in every if a["status"] == "failed"])
    broken |= {(f["name"],) for f in files if f["status"] == "failed"}
    bad_file = any(f["status"] == "failed" for f in files)
    data = {"numTotalTestSuites": len(suites), "numPassedTestSuites": len(suites) - len(broken),
            "numFailedTestSuites": len(broken), "numPendingTestSuites": 0,
            "numTotalTests": len(every), "numPassedTests": count("passed"), "numFailedTests": count("failed"),
            "numPendingTests": count("pending", "skipped"), "numTodoTests": count("todo"),
            "success": not bad_file, "startTime": 1, "testResults": files}
    fail = bad_file
    if on("inconsistent"): data["numFailedTests"] = 0
    if mutate and key == "filestatus": files[-1]["status"] = json.loads(value)
    elif mutate and key == "laststatus": files[-1]["assertionResults"][-1]["status"] = json.loads(value)
    elif mutate and key.startswith("last."):
        if op.startswith("del"): del files[-1]["assertionResults"][-1][key[5:]]
        else: files[-1]["assertionResults"][-1][key[5:]] = json.loads(value)
    elif mutate and op.startswith("del"): data.pop(key, None)
    elif mutate and key in data: data[key] = json.loads(value)
    body = json.dumps(data)
    if on("badjson"): body = body[:len(body) // 2]
    if not on("noresult"):
        pathlib.Path(out).write_text(body)
        line = "JSON report written to " + out
        say(" " * 100_000 + line if on("padded") else line)
else:
    assert sys.argv[-2:] == ["--output", "machine"]
    lines = ['1 START ' + json.dumps(str(cwd))]
    lines.append('2 WARNING "src/lib/Old.svelte" 3:1 "Unused CSS selector \\".x\\""')
    errors = 0
    if red: lines.append('3 ERROR "src/lib/a.ts" 2:2 "Cannot find name \'y\'."'); errors += 1
    if hit:
        place = "1:140" if mode == "be30" else "1:14"
        text = "Type 'string' is not assignable to type 'number'." + (" Did you mean it?" if mode == "longer" else "")
        name = "src/lib/council_pilot_injected.ts" + (".bak" if mode == "renamed" else "")
        line = "4 ERROR " + json.dumps(str(cwd / name)) + " " + place + " " + json.dumps(text)
        lines.append(" " * 100_000 + line if mode == "padded" else line); errors += 1
        if mode in ("extra_diag", "two_messages"):
            lines.append('5 ERROR "src/lib/a.ts" 9:9 "Something else is wrong."'); errors += 1
    if on("tsconfig", "tsconfig_always"):
        lines.append('6 ERROR "tsconfig.json" 1:1 "File \'@tsconfig/svelte/tsconfig.json\' not found."'); errors += 1
    if on("file_error"): lines.append('7 FAILURE "Error: EACCES: permission denied"')
    fail = errors > 0
    done = {"files": 12 + hit, "errors": 0 if on("inconsistent") else errors, "warnings": 1,
            "problems": 1 + errors}
    if mutate and key in done: done[key] = json.loads(value)
    if not on("noresult"):
        lines.append("9 COMPLETED %(files)d FILES %(errors)d ERRORS %(warnings)d WARNINGS "
                     "%(problems)d FILES_WITH_PROBLEMS" % done)
    if on("nostart", "nostart_always"): del lines[0]
    if on("twostart"): lines.insert(1, lines[0])
    if on("latestart"): lines.insert(2, lines.pop(0))
    if on("twocompleted"): lines.append(lines[-1])
    if on("aftercompleted"): lines.append('9 WARNING "src/lib/Old.svelte" 4:1 "Late."')
    if on("backwards"): lines[0] = "8" + lines[0][1:]
    if on("samefile"):   # the same file named twice: one affected file, not two
        lines.insert(-1, '4 WARNING "src/lib/Old.svelte" 5:1 "Again."')
    if on("badjson"): lines[1] = '2 WARNING "src/lib/Old.svelte 3:1 unterminated'
    say("\n".join(lines))
if on("flood", "flood_always"):   # more than the stream limit, after everything valid
    for _ in range(1100): say("x" * 1023, sys.stderr)
if on("late_worker"): say("Unhandled Rejection: Error: Worker exited unexpectedly", sys.stderr)
sys.exit(1 if fail else 0)
'''
VERSIONS = {"vitest": "5.1.2", "svelte-check": "4.8.1", "typescript": "5.9.3"}
BOTH = ("ts_error", "test_failure")


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                    "-c", "commit.gpgsign=false", *args], check=True, capture_output=True)


def listing(folder):
    return sorted(str(p.relative_to(folder)) for p in folder.rglob("*"))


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

    def mode(self, both=None, **modes):
        if both:
            modes = {"vitest": both, "svelte-check": both}
        (self.modules / "mode.json").write_text(json.dumps(modes))

    def run_cases(self, leftovers=False, cleaned=True, borrowed_kept=True, **kw):
        kw.setdefault("node_modules", self.modules)
        borrowed = listing(self.modules)
        report = fc.run(self.repo, self.commit, node=sys.executable, scratch=self.scratch,
                        timeout=kw.pop("timeout", 20), **kw)
        # Nothing is left behind, the repository and the borrowed dependencies are
        # untouched, and no local path or internal field leaks into the report.
        if not leftovers:
            self.assertEqual(list(self.scratch.iterdir()), [])
        if cleaned and not leftovers:
            self.assertTrue(all(c["cleaned_up"] for c in report["cases"]))
        if borrowed_kept:
            self.assertEqual(listing(self.modules), borrowed)
        status = subprocess.run(["git", "-C", str(self.repo), "status", "--porcelain"],
                                check=True, capture_output=True, text=True).stdout
        self.assertEqual(status, "")
        text = json.dumps(report)
        self.assertNotIn(str(self.root), text)
        self.assertNotIn("_proof", text)
        self.assertTrue(report["observation_only"])
        self.assertEqual(report["authority"], "none")
        if report["exit_status"] == 0:  # Success always means: all proven and all cleaned up.
            self.assertTrue(set(report["summary"]) <= {"clean", "caught"})
            for case in report["cases"]:
                self.assertTrue(case["cleaned_up"])
                self.assertTrue(all(c["status"] in ("passed", "failed") and not c["problems"]
                                    and not c["unexplained_lines"] for c in case["commands"]))
        return report, {c["case"]: c for c in report["cases"]}

    def command(self, case, name):
        return next(c for c in case["commands"] if c["name"] == name)

    def detectors(self, mode, verdict, summary=None):
        """Both tools in ``mode``; checks both injected cases and returns their detector runs."""
        self.mode(mode)
        report, cases = self.run_cases()
        for case in BOTH:
            self.assertEqual(cases[case]["verdict"], verdict, (mode, case))
        self.assertEqual(report["summary"], summary or {"clean": 1, verdict: 2}, mode)
        self.assertEqual(report["exit_status"], {"caught": 0, "missed": 1}.get(verdict, 3), mode)
        return {case: self.command(cases[case], cases[case]["detector"]) for case in BOTH}

    # --- positive controls -------------------------------------------------------

    def test_clean_baseline_and_both_injections_caught(self):
        self.mode()
        report, cases = self.run_cases()
        self.assertEqual((report["summary"], report["exit_status"]), ({"clean": 1, "caught": 2}, 0))
        self.assertEqual([c["exit_code"] for c in cases["baseline"]["commands"]], [0, 0])
        self.assertEqual(self.command(cases["baseline"], "test")["counts"], {
            "files": {"passed": 2, "failed": 0, "total": 2},
            "suites": {"passed": 2, "failed": 0, "pending": 0, "total": 2},
            "tests": {"passed": 5, "failed": 0, "pending_or_skipped": 0, "todo": 0, "total": 5}})
        self.assertEqual(self.command(cases["baseline"], "check")["counts"],
                         {"files": 12, "errors": 0, "warnings": 1, "files_with_problems": 1})
        check = self.command(cases["ts_error"], "check")
        self.assertEqual((check["exit_code"], check["status"], check["counts"]["errors"]), (1, "failed", 1))
        self.assertEqual(self.command(cases["ts_error"], "test")["status"], "passed")
        test = self.command(cases["test_failure"], "test")
        self.assertEqual((test["exit_code"], test["counts"]["tests"]["failed"]), (1, 1))
        self.assertEqual(test["argv"], ["node", "node_modules/vitest/<bin>", "run", "--reporter=json",
                                        "--outputFile=<results>/test.json"])
        self.assertEqual(check["argv"][-2:], ["--output", "machine"])
        for case in cases.values():
            self.assertGreaterEqual(case["total_seconds"], case["setup_seconds"])
            self.assertTrue(all(c["wall_seconds"] >= 0 for c in case["commands"]))

    def test_100kb_of_blank_output_is_harmless_and_fast(self):
        started = time.perf_counter()
        for run in self.detectors("blank100k_always", "caught").values():
            self.assertEqual((run["problems"], run["unexplained_lines"]), ([], 0))
            self.assertLess(run["wall_seconds"], 5)
        self.assertLess(time.perf_counter() - started, 15)
        # Parsing alone: a megabyte of whitespace lines in well under a second.
        started, problems = time.perf_counter(), []
        self.assertEqual(fc.stream_lines((b" " * 99 + b"\n") * 10_000, problems, "stdout"), [])
        self.assertEqual(fc.parse_check([" ".join(["1"] * 50_000)] * 20, [])[0], None)
        self.assertLess(time.perf_counter() - started, 1)

    def test_read_only_cache_in_the_snapshot_is_cleaned_and_borrowed_files_untouched(self):
        os.chmod(self.modules, 0o555)  # the borrowed folder itself is read-only
        try:
            self.mode("cache_always")
            report, cases = self.run_cases()
        finally:
            os.chmod(self.modules, 0o755)
        self.assertEqual((report["summary"], report["exit_status"]), ({"clean": 1, "caught": 2}, 0))

    def test_valid_skipped_todo_and_pending_tests_are_counted_not_failed(self):
        self.mode(vitest="skips_always")
        report, cases = self.run_cases()
        self.assertEqual((report["summary"], report["exit_status"]), ({"clean": 1, "caught": 2}, 0))
        counts = self.command(cases["test_failure"], "test")["counts"]
        self.assertEqual(counts["tests"], {"passed": 6, "failed": 1, "pending_or_skipped": 3,
                                           "todo": 1, "total": 11})
        self.assertEqual(counts["suites"], {"passed": 5, "failed": 1, "pending": 0, "total": 6})

    # --- a report is checked against itself before anything is concluded ----------

    VITEST_CHANGES = [  # (one changed field, in a report that is otherwise the positive control)
        "numTotalTests=7", "numTotalTests=0", "numPassedTests=4", "numPassedTests=6",
        "numFailedTests=2", "numFailedTests=0", "numPendingTests=99", "numPendingTests=1",
        "numTodoTests=1", "numTotalTestSuites=0", "numTotalTestSuites=4", "numTotalTestSuites=2",
        "numPassedTestSuites=3", "numPassedTestSuites=0", "numFailedTestSuites=0",
        "numFailedTestSuites=2", "numPendingTestSuites=1", "success=true", "filestatus=\"passed\"",
        "filestatus=\"skipped\"", "laststatus=\"disabled\"", "laststatus=\"skipped\"",
        "numTotalTests=\"6\"", "numTotalTests=6.0", "numTotalTests=true", "numTodoTests=-1",
        "numPendingTests=null", "success=1", "testResults={}", "last.failureMessages=[]",
        "last.failureMessages=\"x\"", "last.ancestorTitles=\"\"", "last.title=7"]
    VITEST_REMOVALS = [*fc.TEST_TOTALS, "success", "testResults", "last.status", "last.title",
                       "last.ancestorTitles", "last.failureMessages", "last.fullName"]
    CHECK_CHANGES = ["files=0", "files=1", "errors=0", "errors=2", "warnings=0", "warnings=5",
                     "problems=0", "problems=1", "problems=9"]
    CHECK_ORDER = ["nostart", "twostart", "latestart", "twocompleted", "aftercompleted", "backwards"]

    def one_change(self, tool, mode, case):
        """The detector of ``case`` when only ``tool`` is in ``mode``; the case must be inconclusive."""
        self.mode(**{tool: mode})
        report, cases = self.run_cases()
        run = self.command(cases[case], cases[case]["detector"])
        self.assertEqual((cases[case]["verdict"], report["exit_status"]), ("inconclusive", 3), mode)
        self.assertEqual((run["exit_code"], run["status"], run["counts"]), (1, "uncertain", None), mode)
        self.assertIn("result_not_usable", run["problems"], mode)
        self.assertNotIn("caught", {cases[case]["verdict"]}, mode)
        return report

    def test_each_vitest_count_changed_alone_makes_the_report_unusable(self):
        for change in self.VITEST_CHANGES:
            self.one_change("vitest", "set:" + change, "test_failure")
        for name in self.VITEST_REMOVALS:
            self.one_change("vitest", "del:" + name, "test_failure")

    def test_each_svelte_check_count_or_line_out_of_place_makes_the_report_unusable(self):
        for change in self.CHECK_CHANGES:  # "files=0": no file checked, yet files affected
            self.one_change("svelte-check", "set:" + change, "ts_error")
        for mode in self.CHECK_ORDER:
            self.one_change("svelte-check", mode, "ts_error")
        self.mode(**{"svelte-check": "samefile"})  # control: two findings in one file is consistent
        self.assertEqual(self.run_cases()[0]["summary"], {"clean": 1, "inconclusive": 1, "caught": 1})
        self.mode()

    def test_contradictory_baseline_reports_are_inconclusive_despite_exit_zero(self):
        for tool, mode in (("vitest", "set_always:numPendingTests=99"), ("vitest", "del_always:numTodoTests"),
                           ("vitest", "set_always:numTotalTestSuites=0"),
                           ("svelte-check", "set_always:files=0"), ("svelte-check", "nostart_always")):
            self.mode(**{tool: mode})
            report, cases = self.run_cases()
            name = "test" if tool == "vitest" else "check"
            self.assertEqual(self.command(cases["baseline"], name)["exit_code"], 0, mode)
            self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3), mode)

    def test_reports_reconcile_in_isolation(self):
        test = lambda title, status="passed": {"ancestorTitles": [], "title": title, "fullName": title,
                                               "status": status, "failureMessages": []}
        def report(**changes):  # "99 pending of two": two tests, both passed
            data = {"numTotalTestSuites": 1, "numPassedTestSuites": 1, "numFailedTestSuites": 0,
                    "numPendingTestSuites": 0, "numTotalTests": 2, "numPassedTests": 2,
                    "numFailedTests": 0, "numPendingTests": 0, "numTodoTests": 0, "success": True,
                    "testResults": [{"name": "/s/a.test.ts", "status": "passed", "message": "",
                                     "assertionResults": [test("one"), test("two")]}]}
            return fc.parse_test({**data, **changes}, ["/s"])
        self.assertEqual(report()["counts"]["tests"]["total"], 2)
        self.assertEqual(report()["assertions"][0][0], "a.test.ts")
        for changes in ({"numPendingTests": 99}, {"numPendingTests": 99, "numTotalTests": 101},
                        {"numPassedTests": 1, "numPendingTests": 1}, {"numTodoTests": 2},
                        {"numTotalTestSuites": 5}, {"numTotalTestSuites": 0, "numPassedTestSuites": 0},
                        {"success": False}, {"numFailedTestSuites": 1, "numPassedTestSuites": 0}):
            self.assertIsNone(report(**changes), changes)
        for junk in (None, [], "x", 3, {"success": True}):
            self.assertIsNone(fc.parse_test(junk, []))
        lines = ['1 START "/s"', '2 ERROR "/s/a.ts" 1:1 "x"', '3 COMPLETED 1 FILES 1 ERRORS 0 WARNINGS 1 FILES_WITH_PROBLEMS']
        self.assertEqual(fc.parse_check(lines, ["/s"])[0]["errors"], [("a.ts", "1:1", "x")])
        zero = lines[:2] + ['3 COMPLETED 0 FILES 1 ERRORS 0 WARNINGS 1 FILES_WITH_PROBLEMS']
        for bad in (zero, lines[1:], lines[:2], lines[::-1], [lines[0], lines[2], lines[1]], [lines[2]], []):
            self.assertIsNone(fc.parse_check(bad, ["/s"])[0], bad)

    # --- nothing but the exact injected failure counts ---------------------------

    def test_expected_failure_must_match_exactly(self):
        # "expected 2 to be 30" / column 140; the right text in a longer one; another
        # test or file name; a second message.
        for mode in ("be30", "longer", "renamed"):
            for run in self.detectors(mode, "inconclusive").values():
                self.assertEqual((run["exit_code"], run["status"], run["problems"]), (1, "failed", []), mode)
        self.mode(vitest="two_messages")
        self.assertEqual(self.run_cases()[1]["test_failure"]["verdict"], "inconclusive")

    def test_unknown_extra_diagnostics_are_inconclusive(self):
        for run in self.detectors("extra_diag", "inconclusive").values():  # a second structured failure
            self.assertEqual((run["status"], run["problems"]), ("failed", []))
        for run in self.detectors("extra_text", "inconclusive").values():  # a line no format defines
            self.assertEqual(run["status"], "uncertain")
            self.assertIn("unexplained_output", run["problems"])
            self.assertEqual(run["unexplained_sample"][0], "something odd happened")

    def test_infrastructure_errors_beside_valid_results_are_inconclusive(self):
        for mode in ("eacces", "enospc", "worker", "late_worker"):
            for run in self.detectors(mode, "inconclusive").values():
                self.assertEqual((run["exit_code"], run["status"]), (1, "uncertain"), mode)
                self.assertEqual(run["problems"], ["unexplained_output"], mode)
                self.assertIsNotNone(run["counts"], mode)  # the valid result was there too
        for mode in ("eacces_always", "enospc_always"):  # even a baseline that exits 0
            self.mode(mode)
            report, cases = self.run_cases()
            self.assertEqual([c["exit_code"] for c in cases["baseline"]["commands"]], [0, 0])
            self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3), mode)

    def test_file_level_failures_are_not_assertion_failures(self):
        for run in self.detectors("file_error", "inconclusive").values():
            self.assertEqual(run["status"], "uncertain")
        self.mode(vitest="file_missing_dep")
        report, cases = self.run_cases()
        run = self.command(cases["test_failure"], "test")
        self.assertEqual((run["status"], run["reason"]), ("unavailable", "dependency_missing"))

    def test_cut_off_or_over_long_output_is_inconclusive(self):
        for mode, problem in (("flood", "stderr_truncated"), ("padded", "stdout_line_too_long")):
            for run in self.detectors(mode, "inconclusive").values():
                self.assertEqual(run["status"], "uncertain", mode)
                self.assertIn(problem, run["problems"], mode)
        self.mode(vitest="flood_always")  # a passing baseline that could not be read in full
        report, cases = self.run_cases()
        self.assertEqual(self.command(cases["baseline"], "test")["exit_code"], 0)
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))

    def test_missing_malformed_or_contradictory_results_are_inconclusive(self):
        for mode in ("noresult", "badjson", "inconsistent"):
            for run in self.detectors(mode, "inconclusive").values():
                self.assertEqual((run["exit_code"], run["status"], run["counts"]), (1, "uncertain", None), mode)
                self.assertIn("result_not_usable", run["problems"], mode)
        self.mode(vitest="empty_always")  # a test run without tests proves nothing
        self.assertEqual(self.run_cases()[0]["summary"], {"inconclusive": 3})

    def test_samples_of_unexplained_output_carry_no_local_paths(self):
        (self.modules / "vitest/cli.py").write_text("raise RuntimeError('/etc/secret ~/x file:///y')\n")
        report, cases = self.run_cases()
        run = self.command(cases["baseline"], "test")
        self.assertEqual((run["status"], run["exit_code"]), ("uncertain", 1))
        text = json.dumps(run["unexplained_sample"])
        self.assertIn("RuntimeError", text)
        for leak in ("/usr", "/etc", "python3", "~/x", "file:"):
            self.assertNotIn(leak, text)

    def test_startup_failure_crash_and_timeout_are_inconclusive(self):
        for mode, status in (("startup", "uncertain"), ("abort", "uncertain")):
            self.mode(mode)
            report, cases = self.run_cases()
            self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3), mode)
            self.assertEqual(self.command(cases["baseline"], "test")["status"], status)
        self.mode(vitest="sleep")
        report, cases = self.run_cases(timeout=1, cases=["test_failure"])
        test = self.command(cases["baseline"], "test")
        self.assertEqual((test["status"], test["exit_code"]), ("timeout", None))
        self.assertLess(test["wall_seconds"], 10)
        self.assertEqual(report["summary"], {"inconclusive": 2})

    def test_parsing_counts_against_the_time_budget(self):
        real = fc.perf_counter
        with mock.patch.object(fc, "parse_check", side_effect=lambda *a: (time.sleep(1.2), fc.parse_test({}, []))[1:] + ([],)), \
                mock.patch.object(fc, "perf_counter", real):
            report, cases = self.run_cases(timeout=1)
        self.assertEqual(self.command(cases["baseline"], "check")["status"], "timeout")
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))

    def test_companion_command_must_still_pass(self):
        for mode in ("companion_abort", "companion_red"):
            for tool, case, name in (("vitest", "ts_error", "test"), ("svelte-check", "test_failure", "check")):
                self.mode(**{tool: mode})
                report, cases = self.run_cases()
                self.assertNotEqual(self.command(cases[case], name)["status"], "passed")
                self.assertEqual(self.command(cases[case], cases[case]["detector"])["status"], "failed")
                self.assertEqual(cases[case]["verdict"], "inconclusive", (mode, tool))
                self.assertEqual(report["summary"], {"clean": 1, "caught": 1, "inconclusive": 1})
                self.assertEqual(report["exit_status"], 3)

    def test_failing_baseline_and_missed_injection(self):
        self.mode("red")
        report, cases = self.run_cases()
        self.assertEqual(cases["baseline"]["verdict"], "failing")
        self.assertEqual((report["summary"], report["exit_status"]), ({"failing": 1, "inconclusive": 2}, 3))
        self.mode(vitest="blind")
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"clean": 1, "caught": 1, "missed": 1})
        self.assertEqual((cases["test_failure"]["verdict"], report["exit_status"]), ("missed", 1))

    # --- missing dependencies are unavailable -------------------------------------

    def test_missing_dependencies_are_unavailable(self):
        report, cases = self.run_cases(node_modules=self.root / "absent")
        self.assertEqual((report["summary"], report["exit_status"]), ({"unavailable": 3}, 3))
        for case in cases.values():
            self.assertEqual((case["reason"], case["commands"]), ("node_modules_missing", []))
        for run in self.detectors("missing", "unavailable").values():  # noticed by the tool, after a clean baseline
            self.assertEqual((run["exit_code"], run["status"], run["reason"]), (1, "unavailable", "dependency_missing"))
        self.mode("missing_always")
        self.assertEqual(self.run_cases()[0]["summary"], {"unavailable": 3})

    def test_missing_tool_version_mismatch_and_absent_pinned_package(self):
        (self.modules / "svelte-check/cli.py").unlink()
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"unavailable": 3})  # no case without both commands
        self.assertEqual(self.command(cases["ts_error"], "check")["reason"], "tool_missing:svelte-check")
        (self.modules / "svelte-check/cli.py").write_text(FAKE_TOOL)
        (self.modules / "vitest/package.json").write_text(
            json.dumps({"version": "0.0.1", "bin": {"vitest": "./cli.py"}}))
        self.assertEqual(self.run_cases()[1]["baseline"]["reason"], "dependency_version_mismatch:vitest")
        (self.modules / "vitest/package.json").write_text(
            json.dumps({"version": VERSIONS["vitest"], "bin": {"vitest": "./cli.py"}}))
        self.assertEqual(len(fc.PINNED), 8)
        (self.modules / "typescript/package.json").unlink()
        self.assertEqual(self.run_cases()[1]["baseline"]["reason"], "dependency_missing:typescript")

    def test_missing_configuration_dependency_is_unavailable(self):
        self.mode(**{"svelte-check": "tsconfig"})  # reported by the tool after a passing baseline
        report, cases = self.run_cases()
        run = self.command(cases["ts_error"], "check")
        self.assertEqual((run["exit_code"], run["status"], run["reason"]), (1, "unavailable", "dependency_missing"))
        self.mode(**{"svelte-check": "tsconfig_always"})
        self.assertEqual(self.run_cases()[0]["summary"], {"unavailable": 3})
        self.mode()  # checked before anything runs when the commit's tsconfig.json names it
        (self.repo / "tsconfig.json").write_text('{"extends": "@tsconfig/svelte/tsconfig.json"}')
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual((cases["baseline"]["reason"], cases["baseline"]["commands"]),
                         ("config_dependency_missing:@tsconfig/svelte/tsconfig.json", []))
        (self.modules / "@tsconfig/svelte").mkdir(parents=True)
        (self.modules / "@tsconfig/svelte/tsconfig.json").write_text("{}")
        self.assertEqual(self.run_cases()[0]["summary"], {"clean": 1, "caught": 2})

    def test_unknown_script_is_not_run(self):
        self.write_manifest(test="vitest run && touch pwned")
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual(self.command(cases["baseline"], "test"),
                         {"name": "test", "status": "unavailable", "reason": "script_not_recognized"})
        self.assertEqual(report["summary"], {"unavailable": 3})

    # --- cleanup and isolation ----------------------------------------------------

    def test_forced_cleanup_failure_suppresses_success(self):
        self.mode()
        with mock.patch.object(fc.shutil, "rmtree", side_effect=PermissionError("forced")):
            report, cases = self.run_cases(leftovers=True)
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))
        self.assertEqual(cases["baseline"]["verdict_before_cleanup"], "clean")
        for case in cases.values():
            self.assertEqual((case["cleaned_up"], case["reason"]), (False, "cleanup_failed:PermissionError"))
        self.assertEqual(len(list(self.scratch.iterdir())), 3)
        for left in self.scratch.iterdir():
            fc.shutil.rmtree(left)
        # Only the baseline fails to clean up: later cases may not lean on it either.
        calls, real = [], fc.remove_owned
        def first_fails(work, identity):
            calls.append(work)
            return real(work, identity) or ("cleanup_failed:leftover" if len(calls) == 1 else None)
        with mock.patch.object(fc, "remove_owned", side_effect=first_fails):
            report, cases = self.run_cases(cleaned=False)
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))
        self.assertEqual([c["cleaned_up"] for c in report["cases"]], [False, True, True])

    @unittest.skipIf(os.geteuid() == 0, "file permissions do not bind the superuser")
    def test_cleanup_failure_from_a_read_only_scratch_folder(self):
        self.mode()
        real = fc.remove_owned
        def locked(work, identity):  # the scratch folder turns read-only before cleanup
            os.chmod(self.scratch, 0o500)
            return real(work, identity)
        try:
            with mock.patch.object(fc, "remove_owned", side_effect=locked):
                report, cases = self.run_cases(leftovers=True)
        finally:
            os.chmod(self.scratch, 0o700)
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))
        self.assertEqual((cases["baseline"]["reason"], cases["baseline"]["verdict_before_cleanup"]),
                         ("cleanup_failed:PermissionError", "clean"))
        self.assertEqual(cases["ts_error"]["reason"], "helper_io_error:PermissionError")
        self.assertEqual(os.stat(self.scratch).st_mode & 0o777, 0o700)

    def test_cleanup_removes_only_the_owned_folder_and_never_follows_links(self):
        outside = self.root / "outside"
        (outside / "keep").mkdir(parents=True)
        (outside / "keep/file").write_text("borrowed")
        os.chmod(outside / "keep", 0o500)
        work = Path(tempfile.mkdtemp(dir=self.scratch))
        (work / "locked/deep").mkdir(parents=True)
        (work / "locked/deep/f").write_text("")
        (work / "link").symlink_to(outside, target_is_directory=True)
        (work / "locked/link").symlink_to(outside / "keep", target_is_directory=True)
        os.chmod(work / "locked/deep", 0o500)
        os.chmod(work / "locked", 0o500)
        info = os.lstat(work)
        self.assertEqual(fc.remove_owned(work, (info.st_dev, info.st_ino + 1)), "work_folder_replaced")
        self.assertTrue(work.is_dir())
        self.assertIsNone(fc.remove_owned(work, (info.st_dev, info.st_ino)))
        self.assertFalse(os.path.lexists(work))
        self.assertEqual((outside / "keep/file").read_text(), "borrowed")
        self.assertEqual(os.stat(outside / "keep").st_mode & 0o777, 0o500)  # not even its mode changed
        os.chmod(outside / "keep", 0o700)

    def test_change_to_borrowed_dependencies_suppresses_success(self):
        self.mode(vitest="borrowed_always")
        try:
            report, cases = self.run_cases(cleaned=False, borrowed_kept=False)
        finally:
            (self.modules / ".vite").rmdir()
        self.assertEqual(cases["baseline"]["reason"], "borrowed_dependencies_changed")
        self.assertEqual(cases["baseline"]["verdict_before_cleanup"], "clean")
        self.assertEqual(report["exit_status"], 3)
        self.assertNotIn("caught", report["summary"])

    def test_injection_never_follows_links_out_of_the_snapshot(self):
        link = self.repo / "src/lib/council_pilot_injected.ts"
        link.symlink_to(str(self.root / "deps/leak.ts"))  # absolute: the snapshot is refused
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual(report["summary"], {"unavailable": 3})
        self.assertEqual(cases["baseline"]["reason"], "snapshot_unsafe")
        link.unlink()
        link.symlink_to("../../node_modules/leak.ts")  # dangling, towards the dependencies
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual(cases["ts_error"]["reason"], "injection_target_unusable")
        git(self.repo, "rm", "-rq", "src/lib")
        (self.repo / "src").mkdir(exist_ok=True)
        (self.repo / "src/lib").symlink_to("../node_modules/vitest", target_is_directory=True)
        self.commit = self.save()
        report, cases = self.run_cases()
        for case in BOTH:
            self.assertEqual(cases[case]["reason"], "injection_target_unusable")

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

    def test_helper_file_errors_are_inconclusive(self):
        report = fc.run(self.repo, self.commit, node=sys.executable, node_modules=self.modules,
                        scratch=self.root / "no-such-folder", timeout=20)
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))
        self.assertEqual(report["cases"][0]["reason"], "helper_io_error:FileNotFoundError")

    # --- interface ----------------------------------------------------------------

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
