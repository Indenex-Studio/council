"""Tiny fixtures for the opt-in control helper. Real Council runs need COUNCIL_PILOT_REAL=1."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import environment_cases as cases

FILES = {
    "leaf.py": "VALUE = 1\n",
    "mid.py": "import leaf\n\n\ndef value():\n    return leaf.VALUE\n",
    "other.py": "READY = True\n",
    "test_tiny.py": (
        "import unittest\n\nimport mid\nimport other\n\n\n"
        "class Tiny(unittest.TestCase):\n"
        "    def test_value(self):\n        self.assertEqual(mid.value() + 0, 1)\n\n"
        "    def test_other(self):\n        self.assertTrue(other.READY)\n"),
}
TINY = dict(suite="suite", tests=2, target="leaf.py", old="VALUE = 1", new="VALUE = 2",
            witness="test_tiny", failures=frozenset({"test_tiny.Tiny.test_value"}),
            remove="other.py")


class CaseTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="pilot-test-")))
        self.repo, self.scratch = self.root / "repo", self.root / "scratch"
        self.scratch.mkdir()

    def git(self, *args):
        env = {"PATH": os.environ["PATH"], "GIT_CONFIG_GLOBAL": os.devnull,
               "GIT_CONFIG_NOSYSTEM": "1"}
        identity = ["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid",
                    "-c", "commit.gpgsign=false"]
        return subprocess.run(["git", "-C", str(self.repo), *identity, *args], env=env,
                              check=True, capture_output=True, timeout=30).stdout.decode().strip()

    def commit(self, files=FILES):
        if not self.repo.exists():
            self.repo.mkdir()
            self.git("init", "-q")
        for name, text in files.items():
            path = self.repo / "suite" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        self.git("add", "-A")
        self.git("commit", "-q", "--allow-empty", "-m", "fixture")
        return self.git("rev-parse", "HEAD")

    def run_case(self, **changes):
        case = cases.Case(**{"commit": self.commit(), **TINY, **changes})
        return cases.experiment(self.repo, self.scratch, case, repeats=1, timeout=30)

    def test_controls_hold_and_scratch_is_removed(self):
        evidence = self.run_case()
        self.assertTrue(evidence["all_checks_hold"], evidence["checks"])
        self.assertEqual(evidence["tests"]["identities"],
                         ["test_tiny.Tiny.test_other", "test_tiny.Tiny.test_value"])
        control = evidence["negative_control"]
        self.assertEqual(control["import_chain"], ["test_tiny", "mid", "leaf"])
        self.assertEqual([r["verdict"] for r in control["changed"]], ["failure_detected"] * 2)
        self.assertEqual([r["exit_code"] for r in control["changed"]], [1, 1])
        self.assertEqual(control["restored"]["verdict"], "pass")
        self.assertTrue(control["restored"]["files_match_pin"])
        self.assertEqual({p["as_negative_control"] for p in evidence["cold_error_probes"]},
                         {"environment_error"})
        self.assertEqual(len(evidence["cold_error_probes"]), 4)
        self.assertEqual(evidence["cleanup"]["scratch_removed"], True)
        self.assertEqual(list(self.scratch.iterdir()), [])
        self.assertNotIn(str(self.root), json.dumps(evidence))
        # The worktree was never touched; only Git objects were read.
        self.assertEqual(self.git("status", "--porcelain"), "")
        for run in evidence["clean_runs"]:
            self.assertGreater(run["prep_wall_s"], 0)
            self.assertAlmostEqual(run["total_wall_s"], run["prep_wall_s"] + run["test_wall_s"],
                                   places=3)
        self.assertEqual(evidence["warm_runs"][0]["prep_wall_s"], 0)

    def test_an_error_from_the_change_is_not_a_detected_failure(self):
        evidence = self.run_case(new="VALUE = None")  # TypeError, not an assertion
        changed = evidence["negative_control"]["changed"]
        self.assertEqual({r["verdict"] for r in changed}, {"environment_error"})
        self.assertIn("errors_reported", changed[0]["reasons"])
        self.assertFalse(evidence["checks"]["failure_detected_every_time"])
        self.assertFalse(evidence["all_checks_hold"])

    def test_other_failures_and_direct_imports_do_not_satisfy_the_control(self):
        evidence = self.run_case(failures=frozenset({"test_tiny.Tiny.test_other"}))
        self.assertEqual(evidence["negative_control"]["changed"][0]["verdict"], "unexpected")
        self.assertFalse(evidence["all_checks_hold"])
        evidence = self.run_case(target="mid.py", old="return leaf.VALUE",
                                 new="return leaf.VALUE + 1")
        self.assertTrue(evidence["checks"]["failure_detected_every_time"])
        self.assertFalse(evidence["checks"]["change_reaches_witness_only_transitively"])
        self.assertFalse(evidence["all_checks_hold"])

    def test_wrong_baseline_count_fails_the_positive_control(self):
        evidence = self.run_case(tests=3)
        self.assertEqual(evidence["clean_runs"][0]["reasons"], ["unexpected_test_count"])
        self.assertFalse(evidence["checks"]["clean_runs_pass"])

    def test_refusals_leave_no_scratch(self):
        commit = self.commit()
        for changes in ({"commit": commit[:12]}, {"commit": "0" * 40}, {"suite": "absent"},
                        {"old": ""}, {"old": "missing"}, {"new": "VALUE = 1"}):
            with self.subTest(changes=changes), self.assertRaises(cases.Refused):
                cases.experiment(self.repo, self.scratch,
                                 cases.Case(**{"commit": commit, **TINY, **changes}), repeats=1)
            self.assertEqual(list(self.scratch.iterdir()), [])
        for repeats in (0, cases.MAX_REPEATS + 1):
            with self.assertRaises(cases.Refused):
                cases.experiment(self.repo, self.scratch,
                                 cases.Case(**{"commit": commit, **TINY}), repeats=repeats)
        nested = self.commit({"deep/test_more.py": "", "link": ""})
        with self.assertRaises(cases.Refused):
            cases.materialize(self.repo, cases.Case(**{"commit": nested, **TINY}),
                              self.scratch / "copy")
        self.assertEqual(list(self.scratch.iterdir()), [])

    def test_timeout_is_an_environment_error(self):
        suite = self.root / "slow"
        suite.mkdir()
        (suite / "test_slow.py").write_text(
            "import time\nimport unittest\n\n\nclass Slow(unittest.TestCase):\n"
            "    def test_wait(self):\n        time.sleep(30)\n        self.fail('late')\n")
        result = cases.run_suite(suite, timeout=0.5)
        self.assertTrue(result["timed_out"])
        self.assertLess(result["test_wall_s"], 10)
        ids = ["test_slow.Slow.test_wait"]
        self.assertEqual(cases.judge_failure(result, ids, ids)[0], "environment_error")
        self.assertEqual(cases.judge_pass(result, ids)[0], "environment_error")

    def test_inconsistent_reports_are_never_a_verdict(self):
        ids = ["test_a.A.test_one"]
        line = "test_one (test_a.A.test_one) ... FAIL\n"
        rule, bar = "=" * 70, "-" * 70
        block = (f"\n{rule}\nFAIL: test_one (test_a.A.test_one)\n{bar}\n"
                 "Traceback (most recent call last):\nAssertionError: 1 != 2\n")
        tail = f"\n{bar}\nRan 1 test in 0.001s\n\nFAILED (failures=1)\n"

        def verdict(text, code=1):
            result = dict(cases.parse(text), exit_code=code, timed_out=False)
            return cases.judge_failure(result, ids, ids)

        self.assertEqual(verdict(line + block + tail), ("failure_detected", []))
        self.assertEqual(verdict(line + block + tail, code=0)[0], "environment_error")
        self.assertEqual(verdict(line + block + tail, code=-9)[0], "environment_error")
        self.assertIn("failure_count_mismatch", verdict(line + tail)[1])
        self.assertIn("unreadable_report", verdict(line + block)[1])
        self.assertIn("unreadable_report", verdict(line + block + tail + tail)[1])
        self.assertIn("non_assertion_exception",
                      verdict(line + block.replace("AssertionError", "OSError") + tail)[1])
        self.assertIn("errors_reported",
                      verdict(line + block.replace("FAIL:", "ERROR:")
                              + tail.replace("failures", "errors"))[1])
        self.assertIn("skipped_or_unexpected_outcomes",
                      verdict(line + block + tail.replace("=1)", "=1, skipped=1)"))[1])
        self.assertIn("identity_count_mismatch",
                      verdict(line + block + tail.replace("1 test", "2 tests"))[1])
        self.assertIn("module_failed_to_load", verdict(
            "test_a (unittest.loader._FailedTest.test_a) ... ERROR\n" + block + tail)[1])
        self.assertEqual(verdict("")[0], "environment_error")

    def test_nothing_runs_without_opt_in(self):
        with patch("subprocess.Popen", side_effect=AssertionError("unexpected command")), \
                patch("subprocess.run", side_effect=AssertionError("unexpected command")), \
                patch("tempfile.mkdtemp", side_effect=AssertionError("unexpected scratch")), \
                patch("sys.stderr"):
            self.assertEqual(cases.main([]), 2)
            self.assertEqual(cases.main(["--repeats", "1"]), 2)

    def test_pinned_case_names_a_transitive_witness(self):
        case = cases.COUNCIL
        self.assertRegex(case.commit, r"^[0-9a-f]{40}$")
        self.assertTrue(any(f.startswith(case.witness + ".") for f in case.failures))
        self.assertNotEqual(Path(case.target).stem, case.witness)

    @unittest.skipUnless(os.environ.get("COUNCIL_PILOT_REAL") == "1", "opt-in real run")
    def test_real_council_suite(self):
        repo = Path(__file__).resolve().parents[3]
        evidence = cases.experiment(repo, self.scratch, repeats=1)
        self.assertTrue(evidence["all_checks_hold"], evidence["checks"])
        self.assertEqual(evidence["tests"]["count"], 64)


if __name__ == "__main__":
    unittest.main()
