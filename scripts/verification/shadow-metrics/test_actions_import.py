"""Synthetic fixtures only. No observed CI, merge, shadow or timing data."""

import contextlib
import io
import json
import tempfile
import unittest
from dataclasses import dataclass
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace

import actions_import
from actions_import import ImportFailure, import_actions, parse_documents

A, B = "a" * 40, "b" * 40
REPO = "example/synthetic"


def at(seconds):
    moment = datetime(2026, 1, 2, tzinfo=timezone.utc) + timedelta(seconds=seconds)
    return moment.strftime("%Y-%m-%dT%H:%M:%SZ")


def run(run_id, attempt=1, sha=A, pr=7, conclusion="success", created=0, started=None, **changes):
    record = {
        "id": run_id, "run_attempt": attempt, "head_sha": sha, "workflow_id": 1, "event": "pull_request",
        "status": "completed", "conclusion": conclusion, "created_at": at(created),
        "run_started_at": at(created if started is None else started), "updated_at": at(9_000),
        "pull_requests": [] if pr is None else [{"number": pr, "head": {"sha": sha}}],
        "repository": {"full_name": REPO},
    }
    return {**record, **changes}


def job(job_id, run_id, attempt=1, sha=A, start=0, seconds=60, conclusion="success", **changes):
    record = {
        "id": job_id, "run_id": run_id, "run_attempt": attempt, "head_sha": sha, "status": "completed",
        "conclusion": conclusion, "started_at": at(start), "completed_at": at(start + seconds),
    }
    return {**record, **changes}


def runs(*records, total=None):
    return [{"total_count": len(records) if total is None else total, "workflow_runs": list(records)}]


def jobs(*records, total=None):
    return [{"total_count": len(records) if total is None else total, "jobs": list(records)}]


def one(run_record, *job_listings, **options):
    """Import one PR-7 target and return its attempts and diagnostics."""
    result = import_actions([runs(run_record)], job_listings, **options)
    return result.ci[f"pr7@{A}"], result.diagnostics


class ImportTests(unittest.TestCase):
    def test_reruns_and_retriggered_runs_are_attempts_of_one_revision(self):
        result = import_actions(
            [
                runs(run(100, attempt=2, started=600), run(101, created=900), run(102, sha=B, pr=8, conclusion="cancelled")),
                [run(100, conclusion="failure")],  # Earlier attempts are exported one by one.
            ],
            [
                jobs(job(1, 100, seconds=120), job(2, 100, start=10, seconds=30, conclusion="failure")),
                jobs(job(3, 100, attempt=2, start=600, seconds=45)),
                jobs(job(4, 101, start=900, seconds=60)),
                jobs(job(5, 102, sha=B, seconds=20, conclusion="cancelled")),
            ],
        )
        self.assertEqual(result.repository, REPO)
        self.assertEqual(result.workflow_id, 1)
        self.assertEqual(list(result.prs), ["pr7", "pr8"])
        self.assertEqual(result.prs["pr7"]["targets"], (f"pr7@{A}",))
        self.assertEqual(
            [(a["run_id"], a["run_attempt"], a["outcome"], a["runner_ms"]) for a in result.ci[f"pr7@{A}"]],
            [(100, 1, "fail", 150_000), (100, 2, "pass", 45_000), (101, 1, "pass", 60_000)],
        )
        # Cancelled work still cost runner time but proves no CI outcome.
        self.assertEqual(result.ci[f"pr8@{B}"][0]["outcome"], "cancelled")
        self.assertEqual(result.ci[f"pr8@{B}"][0]["runner_ms"], 20_000)
        self.assertEqual(result.diagnostics, {"retries": 2})

    def test_merges_and_shadow_decisions_default_to_unknown(self):
        result = import_actions([runs(run(100))])
        self.assertIsNone(result.prs["pr7"]["merged"])
        self.assertIsNone(result.prs["pr7"]["local_overhead_ms"])
        self.assertIsNone(result.prs["pr7"]["ci_latency_ms"])
        self.assertEqual(result.shadow, {})
        for gap in (*actions_import.STANDING_GAPS, "merge_status_unknown", "shadow_decision_unknown", "runner_time_unknown"):
            self.assertIn(gap, result.gaps)
        self.assertNotIn("run_listing_absent", result.gaps)
        self.assertIn("run_listing_absent", import_actions([[run(100)]]).gaps)

    def test_a_new_revision_is_a_new_target_on_the_same_pr(self):
        result = import_actions([runs(run(101, sha=B, created=50), run(100))])
        self.assertEqual(result.prs["pr7"]["targets"], (f"pr7@{A}", f"pr7@{B}"))
        self.assertNotIn("retries", result.diagnostics)

    def test_empty_listing_imports_nothing(self):
        result = import_actions([runs()])
        self.assertEqual((result.prs, result.ci, result.workflow_id, result.repository), ({}, {}, None, None))


class RunValidationTests(unittest.TestCase):
    def test_truncated_or_inconsistent_run_listing_is_rejected(self):
        for listing in (
            runs(run(100), total=2),
            runs(run(100), run(101), total=1),
            runs(run(100), total=2) + runs(run(101), total=3),
            runs(run(100), run(100), total=2),  # A page shift repeated one run and hid another.
        ):
            with self.assertRaisesRegex(ImportFailure, "truncated"):
                import_actions([listing])

    def test_pages_of_one_listing_combine_and_exact_repeats_collapse(self):
        pages = runs(run(100), total=2) + runs(run(101, created=5), total=2) + runs(run(101, created=5), total=2)
        attempts = import_actions([pages, [run(100)]]).ci[f"pr7@{A}"]
        self.assertEqual([a["run_id"] for a in attempts], [100, 101])

    def test_conflicting_copies_of_a_run_are_rejected(self):
        with self.assertRaisesRegex(ImportFailure, "conflicting"):
            import_actions([runs(run(100)), [run(100, conclusion="failure")]])

    def test_malformed_run_fields_are_rejected(self):
        for changes in (
            {"id": True}, {"id": 0}, {"id": "100"}, {"id": 2**63}, {"run_attempt": 0}, {"run_attempt": None},
            {"head_sha": "abc"}, {"head_sha": "A" * 40}, {"workflow_id": 1.0}, {"event": ""}, {"status": None},
            {"conclusion": 3}, {"created_at": "2026-01-02 00:00:00"}, {"created_at": "2026-02-30T00:00:00Z"},
            {"created_at": "2026-01-02T00:00:00+00:00"}, {"updated_at": None}, {"run_started_at": 5},
            {"created_at": at(10)},  # started before created
            {"created_at": at(9_500), "run_started_at": at(9_500)},  # updated before created
            {"pull_requests": {}}, {"pull_requests": [{"number": "7"}]}, {"repository": None},
            {"repository": {"full_name": ""}},
        ):
            with self.subTest(changes=changes), self.assertRaises(ImportFailure):
                import_actions([runs(run(100, **changes))])
        with self.assertRaises(ImportFailure):
            import_actions([["not a run"]])
        with self.assertRaises(ImportFailure):
            import_actions([[{"total_count": "1", "workflow_runs": []}]])

    def test_attempts_of_one_run_must_agree(self):
        for later in (
            run(100, attempt=2, sha=B), run(100, attempt=2, workflow_id=2),
            run(100, attempt=2, event="push"), run(100, attempt=2, created=1),
        ):
            with self.subTest(later=later), self.assertRaisesRegex(ImportFailure, "disagree"):
                import_actions([[run(100), later]])
        with self.assertRaisesRegex(ImportFailure, "out of order"):
            import_actions([[run(100, started=50), run(100, attempt=2, started=40)]])

    def test_repository_must_be_single_and_expected(self):
        other = run(101, repository={"full_name": "example/other"})
        with self.assertRaisesRegex(ImportFailure, "repository"):
            import_actions([runs(run(100), other)])
        with self.assertRaisesRegex(ImportFailure, "repository"):
            import_actions([runs(run(100))], repository="example/other")
        self.assertEqual(import_actions([runs(run(100))], repository="Example/Synthetic").repository, REPO)

    def test_workflow_must_be_chosen_when_several_are_exported(self):
        listing = runs(run(100), run(101, workflow_id=2))
        with self.assertRaisesRegex(ImportFailure, "several workflows"):
            import_actions([listing])
        result = import_actions([listing], workflow_id=2)
        self.assertEqual([a["run_id"] for a in result.ci[f"pr7@{A}"]], [101])
        self.assertEqual(result.diagnostics["ignored_runs"], 1)

    def test_other_events_are_ignored_not_counted_as_retries(self):
        result = import_actions([runs(run(100), run(101, event="push"))])
        self.assertEqual(len(result.ci[f"pr7@{A}"]), 1)
        self.assertEqual(result.diagnostics, {"attempts_without_runner_time": 1, "ignored_runs": 1})


class AttemptTests(unittest.TestCase):
    def test_attempt_absent_from_export_stays_unknown(self):
        attempts, diagnostics = one(run(100, attempt=3, started=500))
        self.assertEqual([(a["run_attempt"], a["outcome"]) for a in attempts], [(1, "missing"), (2, "missing"), (3, "pass")])
        self.assertEqual(diagnostics["missing_attempts"], 2)
        self.assertEqual(diagnostics["retries"], 2)
        self.assertIn("attempts_missing", import_actions([runs(run(100, attempt=2))]).gaps)

    def test_only_success_and_failure_are_known_outcomes(self):
        for conclusion in (*actions_import.UNKNOWN_CONCLUSIONS, None, "pass", "fail", "made_up"):
            attempts, _ = one(run(100, conclusion=conclusion))
            expected = conclusion if conclusion in actions_import.UNKNOWN_CONCLUSIONS else "unknown"
            self.assertEqual(attempts[0]["outcome"], expected)
        attempts, _ = one(run(100, status="in_progress", conclusion=None))
        self.assertEqual(attempts[0]["outcome"], "in_progress")
        attempts, _ = one(run(100, status="queued", conclusion="success"))
        self.assertEqual(attempts[0]["outcome"], "in_progress")

    def test_runner_time_needs_a_complete_job_listing(self):
        self.assertIsNone(one(run(100))[0][0]["runner_ms"])
        attempts, diagnostics = one(run(100), jobs(job(1, 100), total=2))
        self.assertIsNone(attempts[0]["runner_ms"])
        self.assertEqual(diagnostics["truncated_job_listings"], 1)
        # A single job object proves nothing about the rest of its attempt.
        self.assertIsNone(one(run(100), [job(1, 100)])[0][0]["runner_ms"])
        # A second, complete listing of the same attempt settles it.
        attempts, _ = one(run(100), jobs(job(1, 100), total=2), jobs(job(1, 100), job(2, 100, seconds=5)))
        self.assertEqual(attempts[0]["runner_ms"], 65_000)
        _, diagnostics = one(run(100), jobs())
        self.assertEqual(diagnostics["empty_job_listings"], 1)

    def test_skipped_jobs_add_nothing_even_with_odd_timestamps(self):
        skipped = job(2, 100, conclusion="skipped", started_at=at(50), completed_at=at(40))
        unset = job(3, 100, conclusion="skipped", started_at=None, completed_at=None)
        attempts, diagnostics = one(run(100), jobs(job(1, 100), skipped, unset))
        self.assertEqual(attempts[0]["runner_ms"], 60_000)
        self.assertNotIn("implausible_job_times", diagnostics)

    def test_unfinished_or_implausible_jobs_leave_runner_time_unknown(self):
        for bad, reason in (
            (job(2, 100, status="in_progress", conclusion=None, completed_at=None), "unfinished_jobs"),
            (job(2, 100, started_at=None), "unfinished_jobs"),
            (job(2, 100, conclusion="cancelled", started_at=at(50), completed_at=at(40)), "implausible_job_times"),
            (job(2, 100, start=-30), "implausible_job_times"),  # before the run existed
        ):
            attempts, diagnostics = one(run(100, created=0), jobs(job(1, 100), bad))
            self.assertIsNone(attempts[0]["runner_ms"])
            self.assertEqual(diagnostics[reason], 1)

    def test_partial_rerun_counts_each_job_once(self):
        first = run(100, conclusion="failure")
        second = run(100, attempt=2, started=600)
        carried = job(11, 100, attempt=2, start=0, seconds=120)  # New id, old timestamps.
        result = import_actions(
            [[first, second]],
            [
                jobs(job(1, 100, seconds=120), job(2, 100, seconds=30, conclusion="failure")),
                jobs(carried, job(2, 100, attempt=2, start=0, seconds=30), job(12, 100, attempt=2, start=600, seconds=40)),
            ],
        )
        self.assertEqual([a["runner_ms"] for a in result.ci[f"pr7@{A}"]], [150_000, 40_000])
        self.assertEqual(result.diagnostics["carried_over_jobs"], 1)
        self.assertEqual(result.diagnostics["jobs_repeated_across_attempts"], 1)

    def test_rerun_job_straddling_the_rerun_start_is_implausible(self):
        result = import_actions(
            [[run(100), run(100, attempt=2, started=600)]],
            [jobs(job(1, 100)), jobs(job(2, 100, attempt=2, start=590, seconds=60))],
        )
        self.assertEqual([a["runner_ms"] for a in result.ci[f"pr7@{A}"]], [60_000, None])

    def test_repeated_job_pages_do_not_double_count(self):
        pages = jobs(job(1, 100), total=2) + jobs(job(2, 100), total=2) + jobs(job(2, 100), total=2)
        self.assertEqual(one(run(100), pages)[0][0]["runner_ms"], 120_000)
        self.assertEqual(one(run(100), jobs(job(1, 100)), jobs(job(1, 100)))[0][0]["runner_ms"], 60_000)

    def test_inconsistent_jobs_are_rejected(self):
        for listing, message in (
            (jobs(job(1, 100, sha=B)), "revision differs"),
            (jobs(job(1, 100, attempt=2)), "newer than exported"),
            (jobs(job(1, 100), job(1, 100, seconds=5)), "conflicting"),
            (jobs(job(1, 100), job(1, 101, attempt=2)), "more than one run"),
        ):
            with self.subTest(message=message), self.assertRaisesRegex(ImportFailure, message):
                import_actions([runs(run(100), run(101, attempt=2))], [listing])
        with self.assertRaisesRegex(ImportFailure, "conflicting"):
            import_actions([runs(run(100))], [jobs(job(1, 100)), jobs(job(1, 100, seconds=5))])
        for changes in ({"id": None}, {"run_id": "100"}, {"run_attempt": False}, {"head_sha": 1},
                        {"status": ""}, {"started_at": "yesterday"}, {"completed_at": 0}):
            with self.subTest(changes=changes), self.assertRaises(ImportFailure):
                import_actions([runs(run(100))], [jobs({**job(1, 100), **changes})])

    def test_jobs_of_unexported_runs_are_set_aside(self):
        attempts, diagnostics = one(run(100), jobs(job(1, 100)), jobs(job(9, 999)))
        self.assertEqual(attempts[0]["runner_ms"], 60_000)
        self.assertEqual(diagnostics["orphan_jobs"], 1)


class AssociationTests(unittest.TestCase):
    def assert_excluded(self, record, reason, observations=None):
        result = import_actions([runs(record)], observations=observations)
        self.assertEqual((result.prs, result.ci), ({}, {}))
        self.assertEqual(result.diagnostics, {reason: 1})
        self.assertIn("runs_without_one_pr", result.gaps)

    def test_runs_without_exactly_one_pr_at_their_revision_are_excluded(self):
        self.assert_excluded(run(100, pr=None), "unassociated_runs")
        two = [{"number": 7, "head": {"sha": A}}, {"number": 8, "head": {"sha": A}}]
        self.assert_excluded(run(100, pull_requests=two), "ambiguous_pr_runs")
        moved = [{"number": 7, "head": {"sha": B}}]
        self.assert_excluded(run(100, pull_requests=moved), "ambiguous_pr_runs")
        self.assert_excluded(run(100, pull_requests=[{"number": 7}]), "ambiguous_pr_runs")

    def test_supplied_revisions_associate_runs_but_never_override(self):
        claim = lambda *numbers: {"revisions": [{"pr": n, "head_sha": A} for n in numbers]}
        result = import_actions([runs(run(100, pr=None))], observations=claim(7, 7))
        self.assertEqual(list(result.ci), [f"pr7@{A}"])
        self.assert_excluded(run(100, pr=None), "ambiguous_pr_runs", claim(7, 8))
        self.assert_excluded(run(100, pr=7), "ambiguous_pr_runs", claim(8))
        self.assert_excluded(run(100, pr=None), "unassociated_runs", {"revisions": [{"pr": 7, "head_sha": B}]})

    def test_attempts_listing_different_prs_are_ambiguous(self):
        result = import_actions([[run(100, pr=7), run(100, attempt=2, pr=8)]])
        self.assertEqual(result.ci, {})
        self.assertEqual(result.diagnostics, {"ambiguous_pr_runs": 1})


class ObservationTests(unittest.TestCase):
    def observed(self, **observations):
        return import_actions([runs(run(100), run(101, sha=B, pr=8))], observations=observations)

    def test_single_consistent_merge_and_decision_are_kept(self):
        result = self.observed(
            merges=[{"pr": 7, "merged": True}, {"pr": 7, "merged": True}, {"pr": 8, "merged": False}],
            shadow=[{"pr": 7, "head_sha": A, "decision": "ShadowReady"}, {"pr": 8, "head_sha": B, "decision": "Blocked"}],
        )
        self.assertIs(result.prs["pr7"]["merged"], True)
        self.assertIs(result.prs["pr8"]["merged"], False)
        self.assertEqual(result.shadow, {f"pr7@{A}": "ShadowReady", f"pr8@{B}": "Blocked"})
        self.assertNotIn("merge_status_unknown", result.gaps)
        self.assertNotIn("shadow_decision_unknown", result.gaps)

    def test_conflicting_or_null_merges_stay_unknown(self):
        result = self.observed(merges=[{"pr": 7, "merged": True}, {"pr": 7, "merged": False}, {"pr": 8, "merged": None}])
        self.assertIsNone(result.prs["pr7"]["merged"])
        self.assertIsNone(result.prs["pr8"]["merged"])
        self.assertEqual(result.diagnostics["ambiguous_merges"], 1)
        self.assertIn("merge_status_unknown", result.gaps)
        result = self.observed(merges=[{"pr": 7, "merged": True}, {"pr": 7, "merged": None}])
        self.assertIsNone(result.prs["pr7"]["merged"])

    def test_conflicting_unrecognized_or_misplaced_decisions_stay_unknown(self):
        result = self.observed(shadow=[
            {"pr": 7, "head_sha": A, "decision": "ShadowReady"}, {"pr": 7, "head_sha": A, "decision": "Blocked"},
            {"pr": 8, "head_sha": B, "decision": "shadowready"},
            {"pr": 8, "head_sha": A, "decision": "ShadowReady"},  # Another revision's decision.
        ], merges=[{"pr": 9, "merged": True}])
        self.assertEqual(result.shadow, {})
        self.assertEqual(result.diagnostics["ambiguous_shadow_decisions"], 1)
        self.assertEqual(result.diagnostics["unrecognized_shadow_decisions"], 1)
        self.assertEqual(result.diagnostics["unmatched_shadow_decisions"], 1)
        self.assertEqual(result.diagnostics["unmatched_merges"], 1)
        self.assertIn("shadow_decision_unknown", result.gaps)
        for decision in (None, "unknown", ""):
            result = self.observed(shadow=[{"pr": 7, "head_sha": A, "decision": decision}])
            self.assertEqual(result.shadow, {})

    def test_malformed_observations_are_rejected(self):
        for observations in (
            [], {"merged": []}, {"merges": {}}, {"merges": [{"pr": 7, "merged": "yes"}]},
            {"merges": [{"pr": 7, "merged": 1}]}, {"merges": [{"pr": "7", "merged": True}]},
            {"shadow": [{"pr": 7, "head_sha": "abc", "decision": "Blocked"}]},
            {"shadow": [{"pr": 7, "head_sha": A, "decision": 1}]}, {"revisions": [{"pr": 7}]}, {"revisions": ["x"]},
        ):
            with self.subTest(observations=observations), self.assertRaises(ImportFailure):
                import_actions([runs(run(100))], observations=observations)


@dataclass(frozen=True)
class StandInPR:
    category: str
    targets: tuple
    merged: object = None
    local_overhead_ms: object = None
    ci_latency_ms: object = None


@dataclass(frozen=True)
class StandInAttempt:
    outcome: object
    runner_ms: object = None


def synthetic_import():
    return import_actions(
        [[run(100, conclusion="failure"), run(100, attempt=2, started=600), run(101, sha=B, pr=8, created=20)]],
        [jobs(job(1, 100)), jobs(job(2, 100, attempt=2, start=600, seconds=30)), jobs(job(3, 101, sha=B, start=20))],
        observations={
            "merges": [{"pr": 7, "merged": True}, {"pr": 8, "merged": False}],
            "shadow": [{"pr": 7, "head_sha": A, "decision": "ShadowReady"}],
        },
    )


class ComparisonTests(unittest.TestCase):
    def test_inputs_use_the_metrics_module_types(self):
        compare = lambda prs, ci, shadow: {"seen": (prs, ci, shadow)}
        metrics = SimpleNamespace(SyntheticPR=StandInPR, Attempt=StandInAttempt, compare=compare)
        imported = synthetic_import()
        prs, ci, shadow = actions_import.comparison_inputs(imported, metrics)
        self.assertEqual(prs["pr7"], StandInPR("uncategorized", (f"pr7@{A}",), merged=True))
        self.assertEqual(ci[f"pr7@{A}"], (StandInAttempt("fail", 60_000), StandInAttempt("pass", 30_000)))
        self.assertEqual(shadow, {f"pr7@{A}": "ShadowReady"})
        self.assertEqual(actions_import.report(imported, metrics)["comparison"], {"seen": (prs, ci, shadow)})

    def test_report_makes_no_live_claim_and_is_json(self):
        report = json.loads(json.dumps(actions_import.report(synthetic_import())))
        self.assertEqual((report["kind"], report["live"]), ("offline_import", False))
        self.assertNotIn("comparison", report)
        self.assertTrue(set(actions_import.STANDING_GAPS) <= set(report["gaps"]))

    @unittest.skipUnless(Path(__file__).with_name("shadow_metrics.py").is_file(), "T329 shadow_metrics.py not present")
    def test_against_t329_compare(self):
        metrics = actions_import._load_metrics(Path(__file__).with_name("shadow_metrics.py"))
        comparison = actions_import.report(synthetic_import(), metrics)["comparison"]
        overall = comparison["overall"]
        self.assertIn("synthetic_only", comparison["activation_blockers"])
        self.assertIn("false_accept", comparison["activation_blockers"])  # The passing re-run does not erase it.
        self.assertIn("unknown_pair", comparison["activation_blockers"])  # PR 8 has no shadow decision.
        self.assertEqual((overall["attempts"], overall["retries"], overall["merged_prs"]), (3, 1, 1))
        self.assertEqual(overall["runner"]["total_ms"], 150_000)
        self.assertEqual(overall["runner_minutes_per_merged_pr"], 2.5)
        # Unknown merge status or runner time keeps the ratio null.
        unknown = actions_import.report(import_actions([runs(run(100))], [jobs(job(1, 100))]), metrics)["comparison"]
        self.assertIsNone(unknown["overall"]["runner_minutes_per_merged_pr"])
        self.assertEqual(unknown["overall"]["unknown_merges"], 1)

    @unittest.skipUnless(Path(__file__).with_name("shadow_metrics.py").is_file(), "T329 shadow_metrics.py not present")
    def test_partial_rerun_and_missing_attempt_through_t329(self):
        metrics = actions_import._load_metrics(Path(__file__).with_name("shadow_metrics.py"))
        ready = lambda pr, sha: {"pr": pr, "head_sha": sha, "decision": "ShadowReady"}
        # PR 7: attempt 1 fails; the re-run of the failed job carries the successful job forward.
        rerun_runs = [run(100, conclusion="failure"), run(100, attempt=2, started=600)]
        rerun_jobs = [
            jobs(job(1, 100, seconds=120), job(2, 100, seconds=30, conclusion="failure")),
            jobs(job(11, 100, attempt=2, start=0, seconds=120), job(12, 100, attempt=2, start=600, seconds=40)),
        ]
        merged = [{"pr": 7, "merged": True}, {"pr": 8, "merged": True}]
        complete = actions_import.report(import_actions(
            [rerun_runs], rerun_jobs, observations={"merges": merged[:1], "shadow": [ready(7, A)]},
        ), metrics)
        overall = complete["comparison"]["overall"]
        self.assertEqual(complete["diagnostics"], {"carried_over_jobs": 1, "retries": 1})
        self.assertEqual((overall["attempts"], overall["retries"]), (2, 1))
        self.assertEqual(overall["runner"]["total_ms"], 190_000)  # Not 310,000: the carried job is paid once.
        self.assertEqual(overall["runner_minutes_per_merged_pr"], 190_000 / 60_000)
        self.assertEqual((overall["false_accepts"], overall["confirmed"]), (1, 0))

        # PR 8: only attempt 2 was exported. It passed, was merged and was predicted ready.
        partial = actions_import.report(import_actions(
            [rerun_runs + [run(200, attempt=2, sha=B, pr=8, created=20, started=700)]],
            rerun_jobs + [jobs(job(21, 200, attempt=2, sha=B, start=700, seconds=10))],
            observations={"merges": merged, "shadow": [ready(7, A), ready(8, B)]},
        ), metrics)
        self.assertEqual(
            [(a["outcome"], a["runner_ms"]) for a in partial["ci"][f"pr8@{B}"]], [("missing", None), ("pass", 10_000)],
        )
        self.assertIn("attempts_missing", partial["gaps"])
        self.assertIn("runner_time_unknown", partial["gaps"])
        comparison = partial["comparison"]
        overall = comparison["overall"]
        # The visible pass confirms nothing and the cheaper-looking total is withheld.
        self.assertEqual((overall["confirmed"], overall["fallback"], overall["unknown_pairs"]), (0, 1, 1))
        self.assertEqual(overall["matrix"]["unknown"]["ShadowReady"], 1)
        self.assertEqual((overall["attempts"], overall["retries"], overall["merged_prs"]), (4, 2, 2))
        self.assertEqual((overall["runner"]["known_prs"], overall["runner"]["missing_prs"]), (1, 1))
        self.assertIsNone(overall["runner"]["total_ms"])
        self.assertIsNone(overall["runner_minutes_per_merged_pr"])
        for blocker in ("synthetic_only", "false_accept", "unknown_pair"):
            self.assertIn(blocker, comparison["activation_blockers"])


class FileTests(unittest.TestCase):
    def test_document_parsing_is_strict(self):
        self.assertEqual(parse_documents(' {"a": 1}\n[{"b": 2}, {"c": 3}]\n'), [{"a": 1}, {"b": 2}, {"c": 3}])
        for text in ("", "  \n", "[]", '{"a": 1, "a": 2}', '{"a": NaN}', '{"a": Infinity}', '{"a": 1} trailing', "{"):
            with self.subTest(text=text), self.assertRaises(ImportFailure):
                parse_documents(text)

    def test_command_reads_saved_exports_and_reports_failures(self):
        with tempfile.TemporaryDirectory() as folder:
            folder = Path(folder)
            pages = runs(run(100), total=2) + runs(run(101, created=5), total=2)
            (folder / "runs.json").write_text("\n".join(map(json.dumps, pages)))  # Concatenated pages.
            (folder / "jobs.json").write_text(json.dumps(jobs(job(1, 100))))
            (folder / "seen.json").write_text(json.dumps({"merges": [{"pr": 7, "merged": True}]}))
            (folder / "short.json").write_text(json.dumps(runs(run(100), total=5)))
            (folder / "binary.json").write_bytes(b"\xff\xfe")
            out, err = io.StringIO(), io.StringIO()
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                code = actions_import.main([
                    "--runs", str(folder / "runs.json"), "--jobs", str(folder / "jobs.json"),
                    "--observations", str(folder / "seen.json"), "--repository", REPO, "--workflow-id", "1",
                ])
                failures = [
                    actions_import.main(["--runs", str(folder / name)])
                    for name in ("short.json", "binary.json", "absent.json")
                ]
                failures.append(actions_import.main(
                    ["--runs", str(folder / "runs.json"), "--observations", str(folder / "runs.json")]
                ))
        self.assertEqual(code, 0)
        report = json.loads(out.getvalue())
        self.assertIs(report["prs"]["pr7"]["merged"], True)
        self.assertEqual([a["runner_ms"] for a in report["ci"][f"pr7@{A}"]], [60_000, None])
        self.assertEqual(failures, [2, 2, 2, 2])
        self.assertEqual(err.getvalue().count("actions_import: "), 4)


if __name__ == "__main__":
    unittest.main()
