"""Deterministic, in-memory checks of the paired-run assessment. Nothing runs."""
from copy import deepcopy
import json
import unittest

from comparison import FIELDS, MIN_WARM_PAIRS, SCHEMA, assess


def row(case="unit", baseline_ms=1000, candidate_ms=40, reused=True, baseline_status="pass",
        candidate_status="pass", revision="r1", recipe="cargo-test-lib"):
    return {"case": case, "revision": revision, "recipe": recipe,
            "baseline_status": baseline_status, "candidate_status": candidate_status,
            "baseline_ms": baseline_ms, "candidate_ms": candidate_ms, "reused": reused}


def good(case="unit"):
    """One cold pair that ties the baseline, then three warm pairs that beat it."""
    return [row(case, 1000, 1000, reused=False), row(case, 1000, 40), row(case, 1010, 50),
            row(case, 990, 45)]


class ComparisonTests(unittest.TestCase):
    def rejected(self, rows, *reasons):
        result = assess(rows)
        self.assertFalse(result["qualifies"], result)
        self.assertFalse(result["authorizes_activation"])
        for reason in reasons:
            self.assertIn(reason, result["reasons"], result)
        return result

    def test_clean_pairs_qualify_without_authorizing_anything(self):
        result = assess(good("a") + good("b"))
        self.assertTrue(result["qualifies"], result)
        self.assertEqual(result["reasons"], [])
        self.assertEqual(result["schema"], SCHEMA)
        self.assertIs(result["observation_only"], True)
        self.assertIs(result["authorizes_activation"], False)
        self.assertEqual(result["counts"], {
            "rows": 8, "invalid_rows": 0, "cases": 2, "pairs": 8, "cold": 2, "warm": 6,
            "unknown": 0, "agreements": 8, "disagreements": 0, "false_accepts": 0,
            "false_rejects": 0, "reused_non_passing": 0, "slowdowns": 0})
        self.assertEqual(sorted(result["cases"]), ["a", "b"])
        json.dumps(result, allow_nan=False)

    def test_paired_times_medians_and_tail_by_case(self):
        case = assess(good())["cases"]["unit"]
        self.assertEqual([(p["row"], p["baseline_ms"], p["candidate_ms"], p["delta_ms"], p["reused"])
                          for p in case["pairs"]],
                         [(0, 1000, 1000, 0, False), (1, 1000, 40, -960, True),
                          (2, 1010, 50, -960, True), (3, 990, 45, -945, True)])
        self.assertEqual(case["all"]["samples"], 4)
        self.assertEqual(case["cold"]["samples"], 1)
        self.assertEqual(case["warm"], {
            "samples": 3, "slowdowns": 0,
            "baseline_ms": {"median": 1000, "tail": 1010, "min": 990, "max": 1010},
            "candidate_ms": {"median": 45, "tail": 50, "min": 40, "max": 50},
            "delta_ms": {"median": -960, "tail": -945, "min": -960, "max": -945}})
        self.assertEqual(case["all"]["candidate_ms"]["median"], 47.5)
        self.assertEqual(case["revisions"], ["r1"])
        self.assertEqual(case["recipes"], ["cargo-test-lib"])

    def test_outlier_moves_the_tail_not_the_median_and_is_flagged(self):
        rows = good() + [row(candidate_ms=41 + i) for i in range(15)] + [row(candidate_ms=9000)]
        result = self.rejected(rows, "slowdown")
        warm = result["cases"]["unit"]["warm"]
        self.assertEqual(warm["samples"], 19)
        self.assertEqual(warm["candidate_ms"]["median"], 48)
        self.assertEqual(warm["candidate_ms"]["tail"], 9000)
        self.assertEqual(warm["candidate_ms"]["max"], 9000)
        self.assertEqual(warm["slowdowns"], 1)
        self.assertEqual(result["slowdowns"], [{
            "row": 19, "case": "unit", "revision": "r1", "recipe": "cargo-test-lib",
            "baseline_ms": 1000, "candidate_ms": 9000, "reused": True, "delta_ms": 8000}])

    def test_tail_is_nearest_rank_and_ignores_one_in_a_hundred(self):
        rows = [row(baseline_ms=5000, candidate_ms=i, reused=i > 1) for i in range(1, 101)]
        timing = assess(rows)["overall"]["all"]["candidate_ms"]
        self.assertEqual((timing["median"], timing["tail"], timing["max"]), (50.5, 95, 100))

    def test_any_slowdown_rejects_with_no_tolerance(self):
        self.rejected(good() + [row(baseline_ms=1000, candidate_ms=1000.001)], "slowdown")
        cold = [row(candidate_ms=1001, reused=False)] + good()[1:]
        result = self.rejected(cold, "slowdown")
        self.assertEqual(result["reasons"], ["slowdown"])
        self.assertEqual(result["cases"]["unit"]["cold"]["slowdowns"], 1)
        self.assertTrue(assess(good() + [row(candidate_ms=1000)])["qualifies"])

    def test_no_savings_target(self):
        rows = [row(candidate_ms=1000, reused=False)] + [row(candidate_ms=999)] * MIN_WARM_PAIRS
        self.assertTrue(assess(rows)["qualifies"])

    def test_false_accept(self):
        result = self.rejected(good() + [row(baseline_status="fail")], "false_accept",
                               "disagreement", "unstable_status")
        self.assertEqual(result["counts"]["false_accepts"], 1)
        self.assertEqual(result["counts"]["false_rejects"], 0)
        self.assertEqual(result["false_accepts"], result["disagreements"])
        self.assertEqual(result["false_accepts"][0]["row"], 4)

    def test_false_reject_is_a_disagreement_not_a_false_accept(self):
        result = self.rejected(good() + [row(candidate_status="fail", reused=False)],
                               "disagreement")
        self.assertNotIn("false_accept", result["reasons"])
        self.assertEqual((result["counts"]["disagreements"], result["counts"]["false_rejects"],
                          result["false_accepts"]), (1, 1, []))

    def test_unknown_never_qualifies(self):
        for change in ({"baseline_status": "unknown"}, {"candidate_status": "unknown"},
                       {"baseline_status": "unknown", "candidate_status": "unknown"}):
            with self.subTest(change=change):
                result = self.rejected(good() + [row(reused=False, **change)], "unknown_status")
                self.assertEqual(result["counts"]["unknown"], 1)
                self.assertEqual(result["counts"]["disagreements"], 0)
                self.assertEqual(result["unknown"][0]["row"], 4)

    def test_agreeing_failures_are_not_enough_without_reuse(self):
        rows = [row(baseline_status="fail", candidate_status="fail", reused=False)] * 5
        self.assertEqual(self.rejected(rows)["reasons"], ["inadequate_samples", "no_exercised_reuse"])

    def test_reused_result_must_be_a_pass(self):
        result = self.rejected(good() + [row(baseline_status="fail", candidate_status="fail")],
                               "reused_non_passing")
        self.assertEqual(result["counts"]["reused_non_passing"], 1)

    def test_no_exercised_reuse(self):
        self.rejected([row(reused=False, candidate_ms=900)] * 6, "no_exercised_reuse")
        result = self.rejected(good("a") + [row("b", reused=False, candidate_ms=900)] * 6,
                               "no_exercised_reuse")
        self.assertTrue(result["cases"]["a"]["qualifies"])
        self.assertFalse(result["cases"]["b"]["qualifies"])

    def test_inadequate_samples(self):
        self.assertEqual(self.rejected(good()[:3])["reasons"], ["inadequate_samples"])
        self.assertEqual(self.rejected(good()[1:])["reasons"], ["inadequate_samples"])
        result = self.rejected(good("a") + good("b")[:2])
        self.assertEqual(result["cases"]["b"]["reasons"], ["inadequate_samples"])

    def test_unstable_status_across_trials(self):
        flaky = [row(baseline_status="fail", candidate_status="fail", reused=False)]
        self.rejected(good() + flaky, "unstable_status")
        other_revision = [row(baseline_status="fail", candidate_status="fail", reused=False,
                              revision="r2")]
        self.assertTrue(assess(good() + other_revision)["qualifies"])

    def test_empty_and_wrong_container(self):
        self.assertEqual(self.rejected([])["reasons"], ["no_exercised_reuse", "no_rows"])
        for rows in (None, (), {}, "rows", iter(good())):
            with self.subTest(rows=type(rows).__name__):
                self.assertEqual(self.rejected(rows)["reasons"], ["invalid_input"])

    def test_one_invalid_row_rejects_the_whole_assessment(self):
        cases = {
            "not_an_object": None,
            "missing_fields": {k: v for k, v in row().items() if k != "reused"},
            "unexpected_fields": dict(row(), tolerance=0.05),
            "invalid_case": row(case=""),
            "invalid_revision": row(revision=" r1"),
            "invalid_recipe": row(recipe=["cargo", "test"]),
            "invalid_baseline_status": row(baseline_status="PASS"),
            "invalid_candidate_status": row(candidate_status="skipped"),
            "invalid_baseline_ms": row(baseline_ms=-1),
            "invalid_candidate_ms": row(candidate_ms=float("nan")),
            "invalid_reused": row(reused=1),
        }
        extra = [("invalid_candidate_ms", row(candidate_ms=float("inf"))),
                 ("invalid_candidate_ms", row(candidate_ms=True)),
                 ("invalid_baseline_ms", row(baseline_ms="1000")),
                 ("invalid_candidate_ms", row(candidate_ms=None)),
                 ("unexpected_fields", {**row(), 1: 2})]
        for reason, bad in [*cases.items(), *extra]:
            with self.subTest(reason=reason):
                result = self.rejected(good() + [bad], "invalid_input")
                self.assertEqual(result["invalid_rows"], [{"row": 4, "reason": reason}])
                self.assertEqual(result["counts"]["pairs"], 4)
                self.assertTrue(result["cases"]["unit"]["qualifies"])
        self.assertEqual(set(row()), FIELDS)

    def test_deterministic_and_does_not_change_its_input(self):
        rows = good("b") + good("a") + [row("a", baseline_status="fail"), None]
        before = deepcopy(rows)
        first = json.dumps(assess(rows), sort_keys=True)
        self.assertEqual(rows, before)
        self.assertEqual(first, json.dumps(assess(deepcopy(rows)), sort_keys=True))
        self.assertEqual(list(assess(rows)["cases"]), ["a", "b"])


if __name__ == "__main__":
    unittest.main()
