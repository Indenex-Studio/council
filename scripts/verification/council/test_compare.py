"""Offline regression cases for the Council comparison, with no CI calls."""

from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import compare


class HistoricalChecks(unittest.TestCase):
    def setUp(self):
        self.before, self.after = json.loads((HERE / "examples/pr4-checks.json").read_bytes())
        # Exercise missing-object behavior even if a later checkout has both heads.
        unavailable = patch.object(compare.adapter, "inspect_revisions",
                                   side_effect=compare.adapter.Deferred("Unavailable in fixture."))
        unavailable.start()
        self.addCleanup(unavailable.stop)

    def test_historical_verdict_is_independent_of_analysis_jobs(self):
        for case, head, expected, failed in (
            (self.before, "ae45653d96e633608c93f4172c44df9ec47e765c", "failure", [156076283030]),
            (self.after, "b1dfb2c0c1a6e9ed0bbdbdc510c558392688cdba", "success", []),
        ):
            report = compare.compare(case, HERE)
            self.assertEqual(report["source_revision"], head)
            self.assertEqual(report["origin"], "github-check-runs")
            self.assertEqual(report["selection_basis"], "full_catalogue_from_reported_paths")
            self.assertEqual(report["required_checks"], list(compare.adapter.RECIPES))
            jobs = [r for r in report["head_check_runs"] if r["app"] == "github-actions"]
            self.assertEqual([r["outcome"] for r in jobs], ["success"] * 4)
            self.assertEqual(report["codeql_verdict"], expected)
            self.assertEqual(report["failed_run_ids"], failed)
            self.assertEqual(report["unmatched_failure_ids"], failed)
            self.assertEqual(set(report["planned_name_outcomes_at_head"].values()), {"unknown"})
            self.assertEqual(report["candidate_verification"], "unknown")

    def simulate(self, runs, **changes):
        case = self.before | {"origin": "synthetic", "check_runs": runs,
                              "total_count": None if runs is None else len(runs)}
        return compare.compare(case | changes, HERE)

    def test_all_recipe_names_passing_cannot_cover_codeql_failure(self):
        failed = next(r for r in self.before["check_runs"] if r["conclusion"] == "failure")
        passes = [failed | {"id": i, "app": "github-actions", "name": name, "conclusion": "success"}
                  for i, name in enumerate([*compare.adapter.RECIPES, "CodeQL"], 1)]
        report = self.simulate(passes + [failed])
        self.assertEqual(report["origin"], "synthetic")
        self.assertEqual(set(report["planned_name_outcomes_at_head"].values()), {"success"})
        self.assertEqual(report["codeql_verdict"], "failure")
        self.assertEqual(report["unmatched_failure_ids"], [failed["id"]])
        self.assertEqual(report["candidate_verification"], "unknown")
        self.assertEqual(self.simulate(passes)["codeql_verdict"], "unknown")

    def test_retry_does_not_hide_failure_in_either_order(self):
        failure = next(r for r in self.before["check_runs"] if r["conclusion"] == "failure")
        retry = failure | {"id": 1, "conclusion": "success"}
        for runs in ([failure, retry], [retry, failure]):
            report = self.simulate(runs)
            self.assertEqual(report["codeql_verdict"], "failure")
            self.assertEqual(report["failed_run_ids"], [failure["id"]])

    def test_missing_pending_skipped_and_insufficient_paths(self):
        verdict = next(r for r in self.before["check_runs"] if r["name"] == "CodeQL")
        for runs in (None, [], [verdict | {"conclusion": "skipped"}],
                     [verdict | {"status": "in_progress", "conclusion": None}]):
            report = self.simulate(runs, changed_path_witnesses=["src/lib/csv.test.ts"])
            self.assertEqual(report["codeql_verdict"], "unknown")
            self.assertEqual(report["selection_basis"], "unknown")
            self.assertIsNone(report["required_checks"])
            self.assertIsNone(report["planned_name_outcomes_at_head"])

    def test_cli_rejects_mixed_origins_before_emitting_a_report(self):
        cases = [self.before, self.after | {"origin": "synthetic"}]
        data = io.BytesIO(json.dumps(cases).encode())
        stdout = io.StringIO()
        with patch.object(Path, "open", return_value=data), redirect_stdout(stdout), \
                redirect_stderr(io.StringIO()):
            self.assertEqual(compare.main(["local.json"]), 2)
        self.assertEqual(stdout.getvalue(), "")

    def test_wrong_head_duplicate_and_truncated_records_rejected(self):
        sample = self.before["check_runs"][0]
        for runs in ([self.after["check_runs"][0]], [sample, sample]):
            with self.assertRaises(ValueError):
                self.simulate(runs)
        with self.assertRaises(ValueError):
            self.simulate([sample], total_count=2)


class LocalSelection(unittest.TestCase):
    def test_existing_fixture_with_no_check_data(self):
        plan = json.loads((HERE / "examples/plan.json").read_bytes())
        snapshot = {key: plan[key] for key in ("repository", *compare.PINS)}
        snapshot.update(origin="synthetic", changed_path_witnesses=[],
                        total_count=None, check_runs=None)
        report = compare.compare(snapshot, HERE.parents[2])
        self.assertEqual(report["selection_basis"], "local_git")
        self.assertEqual(report["required_checks"], [c["check_id"] for c in plan["required_checks"]])
        self.assertEqual(report["codeql_verdict"], "unknown")
        self.assertEqual(report["candidate_verification"], "unknown")


if __name__ == "__main__":
    unittest.main()
