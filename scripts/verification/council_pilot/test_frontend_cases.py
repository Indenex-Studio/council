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
settings = json.loads((borrowed / "mode.json").read_text())
mode = settings.get(tool, "ok")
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
several = dict(pair.split("=") for pair in change.split(",")) if op in ("sets", "sets_always") else {}
if op == "sets" and not hit: several = {}
say = lambda text, stream=sys.stdout: print(text, file=stream, flush=True)

if mode == "sleep": time.sleep(30)
if mode == "swaplogs_always":   # puts pipes where the helper keeps this run's output
    for log in (pathlib.Path(os.environ["HOME"]).parent / "results").glob("*.std*"):
        log.unlink(); os.mkfifo(log)
if mode == "startup": say("Error: startup failed", sys.stderr); sys.exit(1)
if mode == "abort": sys.exit(134)
if on("missing", "missing_always"):
    say("Error: Cannot find package 'jsdom' imported from " + str(cwd / bad), sys.stderr); sys.exit(1)
if mode == "companion_abort" and other: say("FATAL ERROR: heap out of memory", sys.stderr); sys.exit(134)
if on("cache", "cache_always"):          # a tool cache left read-only inside the snapshot
    cache = cwd / "node_modules" / (".vite-" + tool) / "deps"; cache.mkdir(parents=True)
    (cache / "x.js").write_text(""); os.chmod(cache, 0o500); os.chmod(cache.parent, 0o500)
if on("sourcewrite_always"):   # told where the real dependencies are, it writes there
    pathlib.Path(settings["_source"], ".vite").mkdir(exist_ok=True)
if on("scribble_always", "scribble_fail_always"):   # writes all over the dependencies it was given
    for base in (borrowed, cwd / "node_modules"):
        (base / tool / "package.json").write_text("{}")
        (base / tool / "nested" / "deep").mkdir(parents=True, exist_ok=True)
        (base / tool / "nested" / "deep" / "new.js").write_text("changed")
        (base / "typescript" / "lib" / "keep.d.ts").write_text("changed")
        (base / "typescript" / "lib" / "gone.d.ts").unlink(missing_ok=True)
        os.chmod(base / "typescript" / "lib", 0o700)
        (base / ".bin" / "vitest").unlink(missing_ok=True)
        (base / ".bin" / "vitest").write_text("replaced")
    if mode == "scribble_fail_always": sys.exit(134)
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
        frames = ["    at " + str(cwd / bad) + ":4:17",
                  "    at file://" + str(cwd / "node_modules/vitest/dist/runner.js") + ":10:3",
                  "    at new Promise (<anonymous>)",
                  "    at runTest (file://" + str(cwd / "node_modules/vitest/dist/runner.js") + ":20:5)",
                  "    at processTicksAndRejections (node:internal/process/task_queues:95:5)"]
        frames = {"noframes": [], "trail_error": frames + ["Error: ENOSPC: no space left on device, write"],
                  "trail_cause": frames + ["Caused by: Error: boom", "    at " + str(cwd / bad) + ":9:9"],
                  "trail_blank": frames + ["", "Error: late"], "outside_frame": frames + ["    at /etc/evil.js:1:1"],
                  "dotdot_frame": frames + ["    at " + str(cwd) + "/../evil.js:1:1"],
                  "relative_frame": ["    at " + bad + ":4:17"]}.get(mode, frames)
        texts = ["\n".join([text] + frames)] + (["second message"] if mode == "two_messages" else [])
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
                                           group("s3", "todo"), group("s4", "skipped"), one("s5", "skipped")]})
    if on("pendingtest_always"):   # a test that never produced a result
        files.append({"name": str(cwd / "src/lib/p.test.ts"), "status": "passed", "message": "",
                      "assertionResults": [one("p1"), one("p2", "pending")]})
    if on("todosuite_always", "todosuite_pending_always"):   # a describe block of todo tests only
        plan = lambda title: dict(one(title, "todo"), ancestorTitles=["later"], fullName="later " + title)
        files.append({"name": str(cwd / "src/lib/t.test.ts"), "status": "passed", "message": "",
                      "assertionResults": [one("t1"), plan("t2"), plan("t3")]})
    if on("emptyfile_always"):
        files.append({"name": str(cwd / "src/lib/e.test.ts"), "status": "passed", "message": "",
                      "assertionResults": []})
    if (mode == "dropfile" and hit) or (mode == "companion_dropfile" and other): del files[1]
    if mode == "morefiles" and hit:
        files.insert(0, {"name": str(cwd / "src/lib/extra.test.ts"), "status": "passed", "message": "",
                         "assertionResults": [one("x1")]})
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
    if on("suite_pending"): data["numPendingTestSuites"] += 1; data["numTotalTestSuites"] += 1
    if on("todosuite_pending_always"): data["numPendingTestSuites"] += 1; data["numPassedTestSuites"] -= 1
    for field, number in several.items(): data[field] = json.loads(number)
    if mutate and key == "filestatus": files[-1]["status"] = json.loads(value)
    elif mutate and key == "laststatus": files[-1]["assertionResults"][-1]["status"] = json.loads(value)
    elif mutate and key.startswith("last."):
        if op.startswith("del"): del files[-1]["assertionResults"][-1][key[5:]]
        else: files[-1]["assertionResults"][-1][key[5:]] = json.loads(value)
    elif mutate and op.startswith("del"): data.pop(key, None)
    elif mutate and key in data: data[key] = json.loads(value)
    body = json.dumps(data)
    if on("badjson"): body = body[:len(body) // 2]
    if on("fifo_result"): os.mkfifo(out)   # a pipe nobody writes to, where the report belongs
    elif on("dir_result"): os.mkdir(out)
    elif on("link_result"):   # a link to a perfectly good report somewhere else
        (cwd / "report.json").write_text(body); os.symlink(cwd / "report.json", out)
    if on("fifo_result", "dir_result", "link_result"): say("JSON report written to " + out)
    elif not on("noresult"):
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
    checked = 12 + (cwd / bad).exists() + other   # every injected file is one more to check
    if (mode == "dropfile" and hit) or (mode == "companion_dropfile" and other): checked = 3
    if mode == "morefiles" and hit: checked += 5
    done = {"files": checked, "errors": 0 if on("inconsistent") else errors, "warnings": 1,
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
    """Every entry below a folder with its content, mode, change time and link target."""
    state = []
    for path in sorted(folder.rglob("*")):
        info = path.lstat()
        content = (os.readlink(path) if path.is_symlink() else
                   path.read_bytes() if path.is_file() else None)
        state.append((str(path.relative_to(folder)), info.st_mode, info.st_mtime_ns, info.st_ino, content))
    return state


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
        (self.modules / "typescript/lib").mkdir()
        for name in ("keep.d.ts", "gone.d.ts"):
            (self.modules / "typescript/lib" / name).write_text("original")
        os.chmod(self.modules / "typescript/lib", 0o555)
        self.addCleanup(os.chmod, self.modules / "typescript/lib", 0o755)
        (self.modules / ".bin").mkdir()
        (self.modules / ".bin/vitest").symlink_to("../vitest/cli.py")  # a link that stays inside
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
        modes["_source"] = str(self.modules)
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
            "tests": {"passed": 5, "failed": 0, "skipped": 0, "todo": 0, "total": 5}})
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

    def test_valid_skipped_and_todo_tests_are_counted_not_failed(self):
        self.mode(vitest="skips_always")
        report, cases = self.run_cases()
        self.assertEqual((report["summary"], report["exit_status"]), ({"clean": 1, "caught": 2}, 0))
        counts = self.command(cases["test_failure"], "test")["counts"]
        self.assertEqual(counts["tests"], {"passed": 6, "failed": 1, "skipped": 3, "todo": 1, "total": 11})
        self.assertEqual(counts["suites"], {"passed": 5, "failed": 1, "pending": 0, "total": 6})

    # --- suite totals must be what the listed files, blocks and statuses allow -----

    def test_suite_totals_matrix(self):
        one = lambda title, status="passed", path=(): {
            "ancestorTitles": list(path), "title": title, "fullName": title, "status": status,
            "failureMessages": ["AssertionError: x"] if status == "failed" else []}
        entry = lambda name, *tests: {"name": "/s/" + name, "message": "", "assertionResults": list(tests),
                                      "status": "failed" if any(t["status"] == "failed" for t in tests) else "passed"}
        shapes = {  # listed results -> every (total, passed, failed, pending) that may be reported
            "one passing file with one test": ([entry("a", one("t"))], {(1, 1, 0, 0)}),
            "two passing files": ([entry("a", one("t")), entry("b", one("u"), one("v"))], {(2, 2, 0, 0)}),
            "a file whose tests are all skipped": ([entry("a", one("t", "skipped"))], {(1, 1, 0, 0)}),
            "nested blocks, a failure two levels down, a passing file": (
                [entry("a", one("t"), one("u", "failed", ("outer", "inner")), one("v", "passed", ("outer",))),
                 entry("b", one("w", "passed", ("other",)))], {(5, 2, 3, 0)}),
            "a todo-only block beside a passed test": (
                [entry("a", one("t"), one("u", "todo", ("later",)), one("v", "todo", ("later",)))],
                {(2, 2, 0, 0), (2, 1, 0, 1)}),
            "a todo-only file and a todo-only block in it": (
                [entry("a", one("u", "todo", ("later",))), entry("b", one("w", "skipped"), one("x", "todo"))],
                {(3, 3, 0, 0), (3, 2, 0, 1), (3, 1, 0, 2)}),
            "failed and todo-only blocks side by side": (
                [entry("a", one("t", "failed", ("x",)), one("u", "todo", ("y",)), one("v", "skipped", ("z",)))],
                {(4, 2, 2, 0), (4, 1, 2, 1)}),
        }
        accepted = 0
        for label, (results, allowed) in shapes.items():
            tests = [t for r in results for t in r["assertionResults"]]
            count = lambda status: sum(t["status"] == status for t in tests)
            base = {"numTotalTests": len(tests), "numPassedTests": count("passed"),
                    "numFailedTests": count("failed"), "numPendingTests": count("skipped"),
                    "numTodoTests": count("todo"), "success": not count("failed"), "testResults": results}
            for total in range(7):
                for passed in range(7):
                    for failed in range(5):
                        for pending in range(5):
                            proof = fc.parse_test(dict(
                                base, numTotalTestSuites=total, numPassedTestSuites=passed,
                                numFailedTestSuites=failed, numPendingTestSuites=pending), ["/s"])
                            want = (total, passed, failed, pending) in allowed
                            self.assertEqual(proof is not None, want, (label, total, passed, failed, pending))
                            accepted += want
        self.assertEqual(accepted, 11)  # of 7 * 7 * 5 * 5 = 1225 combinations for each of 7 shapes
        # The reported reproduction, spelled out: one passing file and test, no passed suite, one pending.
        self.assertNotIn((1, 0, 0, 1), shapes["one passing file with one test"][1])

    def test_suite_totals_end_to_end(self):
        for change in ("numPassedTestSuites=1,numPendingTestSuites=1",  # adds up, but nothing is todo
                       "numPassedTestSuites=0,numPendingTestSuites=2",
                       "numTotalTestSuites=3,numPendingTestSuites=1",   # a suite nobody listed
                       "numTotalTestSuites=3,numPassedTestSuites=3"):
            self.mode(vitest="sets_always:" + change)
            report, cases = self.run_cases()
            run = self.command(cases["baseline"], "test")
            self.assertEqual((run["exit_code"], run["status"], run["counts"]), (0, "uncertain", None), change)
            self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3), change)
        self.one_change("vitest", "sets:numPassedTestSuites=1,numPendingTestSuites=2", "test_failure")
        for mode, pending in (("todosuite_always", 0), ("todosuite_pending_always", 1)):  # valid, both ways
            self.mode(vitest=mode)
            report, cases = self.run_cases()
            self.assertEqual((report["summary"], report["exit_status"]), ({"clean": 1, "caught": 2}, 0), mode)
            self.assertEqual(self.command(cases["baseline"], "test")["counts"]["suites"],
                             {"total": 4, "passed": 4 - pending, "failed": 0, "pending": pending})
        for mode in ("pendingtest_always", "emptyfile_always"):  # unfinished test; file without tests
            self.mode(vitest=mode)
            report, cases = self.run_cases()
            self.assertEqual(self.command(cases["baseline"], "test")["exit_code"], 0)
            self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3), mode)

    # --- files are read only as regular files, without blocking --------------------

    def test_read_capped_accepts_regular_files_only(self):
        folder = self.root / "reads"
        folder.mkdir()
        (folder / "normal").write_bytes(b"hello")
        (folder / "exact").write_bytes(b"x" * 8)
        (folder / "oversize").write_bytes(b"y" * 9)
        (folder / "empty").write_bytes(b"")
        (folder / "dir").mkdir()
        (folder / "link").symlink_to(folder / "normal")
        (folder / "dangling").symlink_to(folder / "nowhere")
        (folder / "dirlink").symlink_to(folder / "dir", target_is_directory=True)
        os.mkfifo(folder / "fifo")
        expected = {"normal": (b"hello", False), "exact": (b"x" * 8, False), "oversize": (b"y" * 8, True),
                    "empty": (b"", False), "dir": (None, False), "link": (None, False),
                    "dangling": (None, False), "dirlink": (None, False), "fifo": (None, False),
                    "missing": (None, False)}
        open_before = len(os.listdir("/proc/self/fd"))
        for name, want in expected.items():
            if name != "fifo":
                self.assertEqual(fc.read_capped(folder / name, 8), want, name)
        self.assertIsNone(fc.read_json(folder / "link"))
        (folder / "normal").write_text('{"a": 1}')
        self.assertEqual(fc.read_json(folder / "normal"), {"a": 1})
        with mock.patch.object(fc.os, "read", side_effect=OSError(5, "Input/output error")):
            self.assertEqual(fc.read_capped(folder / "normal", 8), (None, False))
        self.assertEqual(len(os.listdir("/proc/self/fd")), open_before)  # every descriptor closed again
        # The pipe has no writer: in a separate process, under a timeout of its own.
        probe = ("import sys, os; sys.path.insert(0, sys.argv[1]); import frontend_cases as fc\n"
                 "before = len(os.listdir('/proc/self/fd'))\n"
                 "print(fc.read_capped(sys.argv[2], 8), fc.read_json(sys.argv[2]),"
                 " len(os.listdir('/proc/self/fd')) == before)")
        done = subprocess.run([sys.executable, "-EsB", "-c", probe, str(Path(fc.__file__).parent),
                               str(folder / "fifo")], capture_output=True, text=True, timeout=10)
        self.assertEqual((done.returncode, done.stdout.strip()), (0, "(None, False) None True"), done.stderr)

    def test_result_that_is_not_a_regular_file_is_inconclusive_and_never_stalls(self):
        started = time.perf_counter()
        for mode in ("fifo_result", "dir_result", "link_result"):
            self.mode(vitest=mode)
            report, cases = self.run_cases(timeout=15)
            run = self.command(cases["test_failure"], "test")
            self.assertEqual((run["exit_code"], run["status"], run["counts"]), (1, "uncertain", None), mode)
            self.assertIn("result_missing_or_not_a_file", run["problems"], mode)
            self.assertLess(run["wall_seconds"], 5, mode)
            self.assertEqual((report["summary"], report["exit_status"]),
                             ({"clean": 1, "caught": 1, "inconclusive": 1}, 3), mode)
        self.mode("swaplogs_always")  # pipes put in place of the output files: read from what was written
        report, cases = self.run_cases(timeout=15)
        self.assertEqual((report["summary"], report["exit_status"]), ({"clean": 1, "caught": 2}, 0))
        self.assertLess(time.perf_counter() - started, 60)
        # A pipe where a dependency's package.json should be: unavailable, not a stall.
        (self.modules / "typescript/package.json").unlink()
        os.mkfifo(self.modules / "typescript/package.json")
        done = subprocess.run(
            [sys.executable, "-IB", str(Path(fc.__file__)), "--repo", str(self.repo), "--commit", self.commit,
             "--node-modules", str(self.modules), "--node", sys.executable, "--scratch", str(self.scratch)],
            capture_output=True, text=True, timeout=30)
        self.assertEqual(done.returncode, 3)
        self.assertEqual(json.loads(done.stdout)["cases"][0]["reason"], "dependency_missing:typescript")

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

    # --- isolation: tools only ever see a private copy of the dependencies --------

    def test_package_and_nested_writes_never_reach_the_borrowed_dependencies(self):
        before = listing(self.modules)
        self.mode("scribble_always")  # both tools rewrite, add, delete and replace files and links
        report, cases = self.run_cases()
        self.assertEqual((report["summary"], report["exit_status"]), ({"clean": 1, "caught": 2}, 0))
        self.mode("scribble_fail_always")  # the same, then they crash
        report, cases = self.run_cases()
        self.assertEqual((report["summary"], report["exit_status"]), ({"inconclusive": 3}, 3))
        self.mode(vitest="scribble_fail_always", **{"svelte-check": "sleep"})  # ... or are killed
        report, cases = self.run_cases(timeout=1, cases=["ts_error"])
        self.assertEqual(self.command(cases["baseline"], "check")["status"], "timeout")
        for case in cases.values():
            self.assertTrue(case["borrowed_dependencies_unchanged"] and case["cleaned_up"])
            self.assertEqual(case["dependencies"]["isolation"], "private_copy")
        # Bytes, modes, times and links are all as they were (the test's own mode file aside;
        # every run above was also compared around itself by run_cases).
        rest = lambda state: [entry for entry in state if entry[0] != "mode.json"]
        self.assertEqual(rest(listing(self.modules)), rest(before))
        self.assertEqual((self.modules / "typescript/lib/keep.d.ts").read_text(), "original")

    def test_private_copy_shares_nothing_with_its_source(self):
        twin = self.modules / "vitest/twin.py"
        os.link(self.modules / "vitest/cli.py", twin)  # a hard link inside the borrowed folder
        target = self.root / "copy"
        made = fc.private_copy(self.modules, target)
        self.assertEqual((made["isolation"], made["links"]), ("private_copy", 1))
        source = {os.lstat(p).st_ino for p in self.modules.rglob("*")}
        for path in target.rglob("*"):
            info = path.lstat()
            self.assertNotIn(info.st_ino, source, path)
            if path.is_file() and not path.is_symlink():
                self.assertEqual(info.st_nlink, 1, path)  # not even linked to its own twin
            self.assertEqual(info.st_uid, os.geteuid())
        self.assertEqual(os.readlink(target / ".bin/vitest"), "../vitest/cli.py")
        self.assertEqual((target / ".bin/vitest").resolve(), (target / "vitest/cli.py").resolve())
        self.assertEqual((target / "vitest/cli.py").read_text(), FAKE_TOOL)
        (target / "vitest/twin.py").write_text("changed")
        self.assertEqual(twin.read_text(), FAKE_TOOL)
        self.assertEqual((target / "vitest/cli.py").read_text(), FAKE_TOOL)

    def test_isolation_that_cannot_be_established_is_unavailable_before_anything_runs(self):
        outside = self.root / "outside"
        outside.mkdir()
        (outside / "marker").write_text("")
        ran = self.root / "ran"
        (self.modules / "vitest/cli.py").write_text(
            "import pathlib; pathlib.Path(%r).write_text('x')\n" % str(ran) + FAKE_TOOL)
        def expect(reason):
            report, cases = self.run_cases()
            self.assertEqual((report["summary"], report["exit_status"]), ({"unavailable": 3}, 3))
            for case in cases.values():
                self.assertEqual((case["reason"], case["commands"]), (reason, []))
            self.assertFalse(ran.exists())  # no tool was started
        for aim in (str(outside), "../../outside", "../../../outside/marker", "/etc/passwd"):
            link = self.modules / "vitest/escape"
            link.symlink_to(aim)
            expect("dependency_isolation_failed:escaping_link")
            link.unlink()
        (self.modules / "inner").mkdir()
        (self.modules / "inner/hop").symlink_to("../vitest/../../../outside")  # leaves, lexically inside at first
        expect("dependency_isolation_failed:escaping_link")
        (self.modules / "inner/hop").unlink()
        os.mkfifo(self.modules / "inner/pipe")
        expect("dependency_isolation_failed:special_file")
        os.unlink(self.modules / "inner/pipe")
        with mock.patch.object(fc, "COPY_ENTRIES", 3):
            expect("dependency_isolation_failed:too_large")
        with mock.patch.object(fc, "COPY_BYTES", 10):
            expect("dependency_isolation_failed:too_large")
        with mock.patch.object(fc.shutil, "copyfileobj", side_effect=OSError(28, "No space left on device")):
            expect("dependency_isolation_failed:OSError")
        self.assertEqual(self.run_cases()[0]["summary"], {"clean": 1, "caught": 2})  # control
        self.assertTrue(ran.exists())

    def test_every_locked_package_must_be_installed(self):
        lock = json.loads((self.repo / "package-lock.json").read_text())
        lock["packages"].update({
            "": {"name": "fixture"}, "node_modules/left-pad": {"version": "1.3.0"},
            "node_modules/fsevents": {"version": "2.3.3", "optional": True},
            "node_modules/vitest/node_modules/tinypool": {"version": "1.0.0"}})
        (self.repo / "package-lock.json").write_text(json.dumps(lock))
        self.commit = self.save()
        report, cases = self.run_cases()
        self.assertEqual((cases["baseline"]["reason"], cases["baseline"]["commands"]),
                         ("dependency_missing:left-pad", []))
        self.assertEqual((report["summary"], report["exit_status"]), ({"unavailable": 3}, 3))
        for name, version in (("left-pad", "1.3.0"), ("vitest/node_modules/tinypool", "0.9.0")):
            (self.modules / name).mkdir(parents=True)
            (self.modules / name / "package.json").write_text(json.dumps({"version": version}))
        self.assertEqual(self.run_cases()[1]["baseline"]["reason"], "dependency_version_mismatch:tinypool")
        (self.modules / "vitest/node_modules/tinypool/package.json").write_text('{"version": "1.0.0"}')
        report, cases = self.run_cases()  # the optional package may stay absent
        self.assertEqual((report["summary"], report["exit_status"]), ({"clean": 1, "caught": 2}, 0))
        self.assertEqual(cases["baseline"]["lockfile_packages_matched"], 5)

    # --- parity with the baseline: no unexplained change of coverage ---------------

    def test_coverage_lost_or_gained_against_the_baseline_is_inconclusive(self):
        for mode in ("dropfile", "morefiles"):  # in the detector itself, the expected failure still there
            for run in self.detectors(mode, "inconclusive").values():
                self.assertEqual((run["exit_code"], run["status"], run["problems"]), (1, "failed", []), mode)
        for tool, case, name in (("vitest", "ts_error", "test"), ("svelte-check", "test_failure", "check")):
            self.mode(**{tool: "companion_dropfile"})  # in the other command, which still passes
            report, cases = self.run_cases()
            self.assertEqual(self.command(cases[case], name)["status"], "passed")
            self.assertEqual(self.command(cases[case], cases[case]["detector"])["status"], "failed")
            self.assertEqual(cases[case]["verdict"], "inconclusive")
            self.assertEqual((report["summary"], report["exit_status"]),
                             ({"clean": 1, "caught": 1, "inconclusive": 1}, 3))
        self.mode(vitest="suite_pending")  # same tests, one more suite reported pending
        self.assertEqual(self.run_cases()[1]["test_failure"]["verdict"], "inconclusive")
        # The expected deltas themselves, from a real pair of runs.
        self.mode()
        report, cases = self.run_cases()
        base, hit = (self.command(cases[c], "check")["counts"] for c in ("baseline", "ts_error"))
        self.assertEqual(hit, dict(base, files=base["files"] + 1, errors=1,
                                   files_with_problems=base["files_with_problems"] + 1))
        other = self.command(cases["test_failure"], "check")["counts"]
        self.assertEqual(other, dict(base, files=base["files"] + 1))
        self.assertEqual(self.command(cases["ts_error"], "test")["counts"],
                         self.command(cases["baseline"], "test")["counts"])

    # --- the whole failure message is checked, not its first line ------------------

    def test_failure_message_must_be_the_expected_text_and_its_stack_only(self):
        for mode in ("trail_error", "trail_cause", "trail_blank", "outside_frame", "dotdot_frame",
                     "relative_frame"):
            self.mode(vitest=mode)
            report, cases = self.run_cases()
            run = self.command(cases["test_failure"], "test")
            self.assertEqual((run["exit_code"], run["status"], run["problems"]), (1, "failed", []), mode)
            self.assertEqual(cases["test_failure"]["verdict"], "inconclusive", mode)
            self.assertEqual((report["summary"], report["exit_status"]),
                             ({"clean": 1, "caught": 1, "inconclusive": 1}, 3), mode)
        self.mode(vitest="noframes")  # control: the bare message is the expected text too
        self.assertEqual(self.run_cases()[0]["summary"], {"clean": 1, "caught": 2})
        first, roots = fc.CASES["test_failure"]["expect"][2], ["/s"]
        ok = lambda *rest: fc.exact_failure_text("\n".join([first, *rest]), first, roots)
        self.assertTrue(ok() and ok("") and ok("    at /s/src/a.ts:1:2", "    at f (file:///s/node_modules/v/i.js:3:4)",
                                               "    at new Promise (<anonymous>)", "    at g (node:internal/x:1:1)"))
        for bad in (("Error: ENOSPC",), ("    at /t/a.ts:1:1",), ("    at /s/../t/a.ts:1:1",), ("", ""),
                    ("    at /s/a.ts:1:1 ",), ("    at f (/etc/x.js:1:1)",), ("    at /s2/a.ts:1:1",),
                    ("at\t/s/a.ts",), ("    at /s/a.ts:1:1", "AssertionError: again"), ("    at eval",)):
            self.assertFalse(ok(*bad), bad)
        self.assertFalse(fc.exact_failure_text(first + "0", first, roots))
        self.assertFalse(fc.exact_failure_text(" " + first, first, roots))
        self.assertFalse(fc.exact_failure_text("\n".join([first] + ["    at /s/a.ts:1:1"] * fc.FRAME_LINES), first, roots))

    def test_missing_package_named_in_a_failure_message_is_unavailable(self):
        (self.modules / "vitest/cli.py").write_text(FAKE_TOOL.replace(
            '"AssertionError: expected 2 to be 3 // Object.is equality")',
            '"Error: Cannot find package \'jsdom\' imported from x")'))
        report, cases = self.run_cases()
        run = self.command(cases["test_failure"], "test")
        self.assertEqual((run["exit_code"], run["status"], run["reason"]), (1, "unavailable", "dependency_missing"))
        self.assertEqual((cases["test_failure"]["verdict"], report["exit_status"]), ("unavailable", 3))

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
        # A tool that is told where the borrowed folder is and writes there anyway.
        self.mode(vitest="sourcewrite_always")
        try:
            report, cases = self.run_cases(cleaned=False, borrowed_kept=False)
        finally:
            (self.modules / ".vite").rmdir()
        self.assertFalse(cases["baseline"]["borrowed_dependencies_unchanged"])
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
