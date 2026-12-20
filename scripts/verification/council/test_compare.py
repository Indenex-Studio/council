"""Offline regression cases for the Council comparison, with no CI calls."""

from contextlib import redirect_stderr, redirect_stdout
from dataclasses import replace
from datetime import datetime, timezone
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
            self.assertEqual(report["reported_codeql_verdict"], expected)
            self.assertEqual(report["codeql_verdict"], "unknown")
            external, = report["required_external_checks"]
            self.assertEqual(external["check_id"], "security.codeql")
            self.assertEqual(external["head_sha"], head)
            self.assertEqual(external["reason"], "no_independent_evidence")
            self.assertEqual(external["mapped_run_ids"], failed or [156080180191])
            self.assertEqual(report["failed_run_ids"], failed)
            self.assertEqual(report["unmatched_failure_ids"], [])
            self.assertEqual(set(report["planned_name_outcomes_at_head"].values()), {"unknown"})
            self.assertEqual(report["candidate_verification"], "unknown")

    # These records simulate an independent caller for tests only. No authority
    # or freshness window is present in the actual captured JSON.
    NOW = datetime(2026, 12, 20, 5, tzinfo=timezone.utc)

    def evidence(self, before=False):
        if before:
            head = "ae45653d96e633608c93f4172c44df9ec47e765c"
            candidate = "62900709047897025c5278ef9d5281cce4d428d9"
            run_id, result, start, end = 156076283030, "failure", "04:38:20", "04:38:22"
        else:
            head = "b1dfb2c0c1a6e9ed0bbdbdc510c558392688cdba"
            candidate = "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34"
            run_id, result, start, end = 156080180191, "success", "04:53:21", "04:53:22"
        return compare.CodeQLEvidence(
            origin="github-check-runs", repository="Indenex-Studio/council", pull_request=4,
            base_revision="5e27a567649e5e0b0af1f81963b48d8fab366190",
            integration_candidate=candidate, valid_until=self.NOW.replace(minute=1),
            run={"app": "github-advanced-security", "name": "CodeQL", "id": run_id,
                 "head_sha": head, "status": "completed", "conclusion": result,
                 "started_at": f"2026-12-20T{start}Z", "completed_at": f"2026-12-20T{end}Z"})

    def external(self, case, evidence, expected="unknown"):
        report = compare.compare(case, HERE, codeql_evidence=evidence, now=self.NOW)
        self.assertEqual(report["codeql_verdict"], expected)
        check, = report["required_external_checks"]
        self.assertEqual(check["verdict"], expected)
        self.assertEqual(report["candidate_verification"], "unknown")
        self.assertNotIn(check["check_id"], report["required_checks"] or [])
        return check

    def test_simulated_independent_records_are_head_only(self):
        self.external(self.before, self.evidence(before=True), "failure")
        self.external(self.after, self.evidence(), "success")
        self.external(self.after, self.evidence(before=True))
        self.external(self.before, self.evidence())

    def test_wrong_sha_source_or_context_never_supplies_a_verdict(self):
        proof = self.evidence()
        for override in ({"origin": "synthetic"}, {"repository": "other/council"},
                         {"pull_request": 3}, {"base_revision": "a" * 40},
                         {"integration_candidate": self.before["integration_candidate"]}):
            self.external(self.after, replace(proof, **override))
        for override in ({"head_sha": self.before["source_revision"]},
                         {"app": "github-actions"}, {"name": "codeql"}, {"id": 42},
                         {"conclusion": "failure"}):
            self.external(self.after, replace(proof, run=proof.run | override))
        self.external(self.after | {"origin": "synthetic"}, proof)
        self.external(self.after | {"base_revision": "a" * 40}, proof)
        self.external(self.after | {"integration_candidate": "b" * 40}, proof)
        wrong_head = "c" * 40
        run = proof.run | {"head_sha": wrong_head}
        case = self.after | {"source_revision": wrong_head, "check_runs": [run], "total_count": 1}
        self.assertEqual(self.external(case, replace(proof, run=run))["reason"], "context_mismatch")

    def test_snapshot_cannot_grant_itself_trust(self):
        with self.assertRaises(ValueError):
            compare.compare(self.after | {"trusted": True}, HERE)
        self.assertEqual(self.external(self.after, {"trusted": True})["reason"],
                         "no_independent_evidence")

    def test_successful_analyzers_and_wrong_app_do_not_replace_aggregate(self):
        proof = self.evidence()
        jobs = [run for run in self.after["check_runs"] if run["app"] == "github-actions"]
        self.assertEqual(len(jobs), 4)
        self.assertTrue(all(job["conclusion"] == "success" for job in jobs))
        for runs in (jobs, jobs + [proof.run | {"app": "github-actions"}],
                     jobs + [proof.run | {"name": "CodeQL (rust)"}]):
            case = self.after | {"check_runs": runs, "total_count": len(runs)}
            self.assertEqual(self.external(case, proof)["reason"], "missing_aggregate")

    def test_unrelated_later_app_cannot_supply_or_hide_a_result(self):
        proof = self.evidence(before=True)
        unrelated = proof.run | {"id": 42, "app": "other-app", "conclusion": "success"}
        for runs, expected in (([unrelated], "unknown"), ([unrelated, proof.run], "failure")):
            case = self.before | {"check_runs": runs, "total_count": len(runs)}
            report = compare.compare(case, HERE, codeql_evidence=proof, now=self.NOW)
            self.assertEqual(report["reported_codeql_verdict"], expected)
            self.assertEqual(report["codeql_verdict"], expected)

    def test_incomplete_or_skipped_aggregate_even_with_matching_evidence(self):
        proof = self.evidence()
        for status, conclusion in (("in_progress", None), ("completed", "skipped"),
                                   ("completed", "neutral"), ("completed", "cancelled")):
            run = proof.run | {"status": status, "conclusion": conclusion}
            case = self.after | {"check_runs": [run], "total_count": 1}
            self.assertEqual(self.external(case, replace(proof, run=run))["reason"], "inconclusive")

    def test_stale_future_and_unverifiable_times(self):
        proof = self.evidence()
        self.external(self.after, replace(proof, valid_until=self.NOW))
        self.external(self.after, replace(proof, valid_until=self.NOW.replace(tzinfo=None)))
        for completed in (None, "invalid", "2026-12-20T05:00:01Z", "2026-12-20T04:53:19Z"):
            run = proof.run | {"completed_at": completed}
            case = self.after | {"check_runs": [run], "total_count": 1}
            self.external(case, replace(proof, run=run))

    def test_conflicting_aggregates_remain_unknown_with_failure_visible(self):
        proof = self.evidence()
        other = proof.run | {"id": 99, "conclusion": "failure"}
        for runs in ([proof.run, other], [other, proof.run]):
            case = self.after | {"check_runs": runs, "total_count": 2}
            check = self.external(case, proof)
            self.assertEqual(check["reason"], "conflicting_or_ambiguous_attempts")
            report = compare.compare(case, HERE, codeql_evidence=proof, now=self.NOW)
            self.assertEqual(report["failed_run_ids"], [99])
            self.assertEqual(report["reported_codeql_verdict"], "failure")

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
        self.assertEqual(report["codeql_verdict"], "unknown")
        self.assertEqual(report["reported_codeql_verdict"], "failure")
        self.assertEqual(report["unmatched_failure_ids"], [failed["id"]])
        self.assertEqual(report["candidate_verification"], "unknown")
        self.assertEqual(self.simulate(passes)["codeql_verdict"], "unknown")

    def test_retry_does_not_hide_failure_in_either_order(self):
        failure = next(r for r in self.before["check_runs"] if r["conclusion"] == "failure")
        retry = failure | {"id": 1, "conclusion": "success"}
        for runs in ([failure, retry], [retry, failure]):
            report = self.simulate(runs)
            self.assertEqual(report["codeql_verdict"], "unknown")
            self.assertEqual(report["reported_codeql_verdict"], "failure")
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
        self.assertEqual(report["required_external_checks"], [])
        self.assertEqual(report["required_checks"], [c["check_id"] for c in plan["required_checks"]])
        self.assertEqual(report["codeql_verdict"], "unknown")
        self.assertEqual(report["candidate_verification"], "unknown")


if __name__ == "__main__":
    unittest.main()
