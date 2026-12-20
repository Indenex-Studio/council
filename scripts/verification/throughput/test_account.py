"""In-memory fixtures only. Even the observed-mode cases use invented numbers."""

import copy
import json
import unittest

from account import account


def fixture(kind="simulated"):
    rows = []
    for side in ("baseline", "candidate"):
        for task in ("a", "b"):
            rows.append(dict(
                id=task, side=side, kind=kind, project="p", cohort="small", task="fix",
                provider="fixture", model="m", model_confirmed=True, subscription="plan",
                concurrency=2, required=["unit"], checks={"unit": "pass"}, outcome="merged",
                attempt_ms=[30], worker_ms=[800], latency_ms=900, queue_ms=50,
                corrections=0, interventions=0, duplicates=0, artifact_hits=0, restore_ms=0,
                adopted=True, bottleneck="queue",
            ))
    return dict(kind=kind, expected_ids=["a", "b"], rows=rows,
                baseline_window_ms=1000, candidate_window_ms=1000)


class Accounting(unittest.TestCase):
    def test_overlap_retry_and_corrections(self):
        batch = fixture("observed")
        batch["rows"][2].update(attempt_ms=[12, 13, 15], worker_ms=[100, 200, 500],
                                corrections=1, outcome="accepted")
        report = account(batch)
        candidate = report["measured_comparison"]["candidate"]
        self.assertEqual(candidate["accepted"], 2)
        self.assertEqual(candidate["merged"], 1)
        self.assertEqual(candidate["attempts"], 4)
        self.assertEqual(candidate["retries"], 2)
        self.assertEqual(candidate["corrections_through_acceptance"], 1)
        self.assertEqual(candidate["first_pass_count"], 1)
        self.assertEqual(candidate["verification_compute_ms"], 70)
        self.assertEqual(candidate["worker_ms"], 1600)
        self.assertEqual(candidate["wall_window_ms"], 1000)
        self.assertEqual(candidate["accepted_per_hour"], 7200)
        self.assertEqual(candidate["accepted_per_day"], 172800)
        batch["rows"].reverse()
        self.assertEqual(json.dumps(report, sort_keys=True), json.dumps(account(batch), sort_keys=True))

    def test_failed_work_charged_once(self):
        batch = fixture("observed")
        batch["rows"][-1].update(outcome="failed", corrections=3, checks={"unit": "fail"})
        summary = account(batch)["measured_comparison"]["candidate"]
        self.assertEqual(summary["worker_ms_per_acceptance"], 1600)
        self.assertEqual(summary["corrections_through_acceptance"], 0)
        self.assertEqual(summary["failed"], 1)
        self.assertEqual(summary["accepted"], 1)

    def test_duplicate_task_or_misaligned_attempts_rejected(self):
        batch = fixture()
        batch["rows"].append(copy.deepcopy(batch["rows"][0]))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            account(batch)
        batch["rows"].pop()
        batch["rows"][0]["worker_ms"].append(10)
        with self.assertRaisesRegex(ValueError, "align"):
            account(batch)

    def test_incomplete_roster(self):
        batch = fixture("observed")
        batch["expected_ids"].append("absent")
        batch["rows"][2].update(outcome="unknown", censored=True, corrections=2)
        batch["rows"][3].update(outcome="unknown")
        result = account(batch)
        candidate = result["candidate"]
        self.assertEqual(candidate["missing_ids"], ["absent"])
        self.assertEqual(candidate["censored_ids"], ["a"])
        self.assertEqual(candidate["unknown_ids"], ["b"])
        self.assertEqual(candidate["recorded"]["failed"], 0)
        self.assertEqual(candidate["recorded"]["worker_ms"], 1600)
        self.assertIsNone(candidate["recorded"]["corrections_through_acceptance"])
        self.assertIsNone(result["measured_comparison"])

    def test_missing_is_not_zero(self):
        batch = fixture("observed")
        del batch["rows"][2]["worker_ms"]
        del batch["rows"][3]["corrections"]
        result = account(batch)
        summary = result["candidate"]["recorded"]
        self.assertIsNone(summary["worker_ms"])
        self.assertIsNone(summary["first_pass_count"])
        self.assertIsNone(summary["corrections_through_acceptance"])
        self.assertIsNone(result["measured_comparison"])
        batch["rows"].clear()
        self.assertIsNone(account(batch)["baseline"]["recorded"]["accepted_per_hour"])

    def test_unconfirmed_and_mismatched_dimensions(self):
        for field, value in (("concurrency", 3), ("provider", "other"), ("model", "other"),
                             ("model_confirmed", False), ("model", None), ("provider", "unknown")):
            batch = fixture("observed")
            batch["rows"][2][field] = value
            result = account(batch)
            self.assertEqual(result["matched_ids"], ["b"])
            self.assertIsNone(result["measured_comparison"])
            if value in (False, None, "unknown"):
                self.assertEqual(result["candidate"]["unconfirmed_dimensions"], ["a"])
                self.assertEqual(result["candidate"]["cohorts"][0]["recorded_tasks"], 1)

    def test_synthetic_improvements_never_become_measured(self):
        for kind in ("simulated", "projected"):
            batch = fixture(kind)
            batch["candidate_window_ms"] = 950
            for row in batch["rows"][2:]:
                row.update(worker_ms=[1], attempt_ms=[1])
            self.assertIsNone(account(batch)["measured_comparison"])
            batch["rows"][0]["kind"] = "observed"
            with self.assertRaisesRegex(ValueError, "mixed evidence"):
                account(batch)

    def test_bounds(self):
        for field, value in (("attempt_ms", [1] * 33), ("concurrency", 0),
                             ("worker_ms", [-1]), ("corrections", True), ("censored", True)):
            batch = fixture()
            batch["rows"][0][field] = value
            with self.assertRaises(ValueError):
                account(batch)


if __name__ == "__main__":
    unittest.main()
