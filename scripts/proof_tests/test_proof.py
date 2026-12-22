import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import proof  # noqa: E402


class Counting(unittest.TestCase):
    def test_reads_each_runner(self):
        cargo = "test result: ok. 12 passed; 0 failed; 1 ignored; 0 measured\ntest result: ok. 3 passed; 0 failed; 0 ignored\n"
        self.assertEqual(proof.tests_run(cargo, proof.CARGO), (15, 1))
        self.assertEqual(proof.tests_run("\x1b[2m      Tests \x1b[22m \x1b[32m490 passed\x1b[39m (490)\n", proof.VITEST), (490, 0))
        self.assertEqual(proof.tests_run("      Tests  1 passed | 3 skipped (4)\n", proof.VITEST), (1, 3))
        self.assertEqual(proof.tests_run("Ran 1 test in 0.1s\n\nOK\n", proof.UNITTEST), (1, 0))
        self.assertEqual(proof.tests_run("Ran 5 tests in 0.1s\n\nOK (skipped=2)\n", proof.UNITTEST), (3, 2))

    def test_failures_and_empty_runs_count_nothing(self):
        self.assertEqual(proof.tests_run("test result: FAILED. 12 passed; 1 failed; 0 ignored\n", proof.CARGO), (0, 0))
        self.assertEqual(proof.tests_run("test result: ok. 0 passed; 0 failed; 9 ignored\n", proof.CARGO), (0, 9))
        self.assertEqual(proof.tests_run("      Tests  1 failed | 3 passed (4)\n", proof.VITEST), (0, 0))
        self.assertEqual(proof.tests_run("Ran 2 tests in 0.1s\n\nOK (skipped=2)\n", proof.UNITTEST), (0, 2))
        self.assertEqual(proof.tests_run("", proof.VITEST), (0, 0))


class Refusing(unittest.TestCase):
    CLOUD = {"CLAUDE_CODE_REMOTE": "true"}

    def test_never_outside_the_cloud(self):
        self.assertIn("never run on the user's computers", proof.refuse_reason({}, "", True, "origin/main"))
        self.assertIsNone(proof.refuse_reason(self.CLOUD, "", True, "origin/main"))
        self.assertIsNone(proof.refuse_reason({"COUNCIL_PROOF_CLOUD": "1"}, "", True, "origin/main"))

    def test_only_a_clean_commit_on_top_of_main(self):
        self.assertIn("Commit your changes", proof.refuse_reason(self.CLOUD, " M a", True, "origin/main"))
        self.assertIn("Merge origin/main", proof.refuse_reason(self.CLOUD, "", False, "origin/main"))


class Plan(unittest.TestCase):
    def test_every_step_runs_once(self):
        planned = [n for c in proof.COLUMNS for n in c] + proof.AFTER
        self.assertEqual(sorted(planned), sorted(proof.STEPS))

    def test_report_shows_a_failure(self):
        steps = [{"title": "A", "pass": True, "detail": "1 tests passed", "seconds": 1},
                 {"title": "B", "pass": False, "detail": "exit code 1", "seconds": 2}]
        text = proof.report({"pass": False, "commit": "c", "tree": "t", "base": "origin/main", "base_commit": "b", "steps": steps})
        self.assertIn("Council proof: FAIL", text)
        self.assertIn("| B | **FAIL**: exit code 1 | 2 s |", text)


if __name__ == "__main__":
    unittest.main()
