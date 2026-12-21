"""Deterministic, in-memory checks of the paired-run assessment. Nothing runs."""
from copy import deepcopy
import json
import unittest

from comparison import FIELDS, MAX_MS, MIN_WARM_PAIRS, SCHEMA, assess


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
        result = self.rejected(good() + other_revision)
        self.assertNotIn("unstable_status", result["reasons"])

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
                named = None if reason in ("not_an_object", "invalid_case") else "unit"
                self.assertEqual(result["invalid_rows"],
                                 [{"row": 4, "reason": reason, "case": named}])
                self.assertEqual(result["counts"]["pairs"], 4)
                case = result["cases"]["unit"]
                self.assertFalse(case["qualifies"])
                self.assertEqual(case["reasons"], ["invalid_input"])
                self.assertEqual(case["invalid_rows"], 1 if named else 0)
        self.assertEqual(set(row()), FIELDS)

    def test_malformed_row_fails_the_case_it_names_and_only_that_case(self):
        result = self.rejected(good("a") + good("b") + [dict(row("b"), reused="yes")],
                               "invalid_input")
        self.assertTrue(result["cases"]["a"]["qualifies"])
        self.assertEqual(result["cases"]["b"]["reasons"], ["invalid_input"])
        self.assertEqual((result["cases"]["a"]["invalid_rows"], result["cases"]["b"]["invalid_rows"]),
                         (0, 1))

    def test_malformed_row_naming_no_case_fails_every_case(self):
        for bad in (None, [], row(case=""), {"baseline_ms": 1}, row(case=7)):
            with self.subTest(bad=bad):
                result = self.rejected(good("a") + good("b") + [bad], "invalid_input")
                for case in ("a", "b"):
                    self.assertEqual(result["cases"][case]["reasons"], ["invalid_input"])

    def test_malformed_row_for_a_case_with_no_valid_rows_still_lists_that_case(self):
        result = self.rejected(good("a") + [row("ghost", candidate_ms=-5)], "invalid_input")
        self.assertTrue(result["cases"]["a"]["qualifies"])
        ghost = result["cases"]["ghost"]
        self.assertEqual(ghost["reasons"], ["inadequate_samples", "invalid_input", "no_exercised_reuse"])
        self.assertEqual((ghost["counts"]["pairs"], ghost["pairs"], ghost["invalid_rows"]), (0, [], 1))
        self.assertEqual(result["counts"]["cases"], 2)
        json.dumps(result, allow_nan=False)

    def test_out_of_range_timings_are_rejected_and_output_stays_strict_json(self):
        huge = [10 ** 309, -10 ** 309, 1e308, 1.7976931348623157e308, float("inf"),
                float("-inf"), float("nan"), MAX_MS + 1, MAX_MS + 0.5, -0.001, 2 ** 63]
        for value in huge:
            for field in ("baseline_ms", "candidate_ms"):
                with self.subTest(value=value, field=field):
                    result = self.rejected(good() + [row(**{field: value})] * 2, "invalid_input")
                    self.assertEqual(result["invalid_rows"],
                                     [{"row": i, "reason": "invalid_" + field, "case": "unit"}
                                      for i in (4, 5)])
                    self.assertFalse(result["cases"]["unit"]["qualifies"])
                    self.assertEqual(result["counts"]["pairs"], 4)
                    json.loads(json.dumps(result, allow_nan=False))

    def test_largest_allowed_timings_keep_derived_metrics_finite(self):
        rows = ([row(baseline_ms=MAX_MS, candidate_ms=MAX_MS, reused=False)]
                + [row(baseline_ms=float(MAX_MS), candidate_ms=0)] * 3
                + [row(baseline_ms=MAX_MS, candidate_ms=0.1)])
        result = assess(rows)
        self.assertTrue(result["qualifies"], result)
        warm = result["cases"]["unit"]["warm"]
        self.assertEqual(warm["baseline_ms"]["median"], MAX_MS)
        self.assertEqual(warm["delta_ms"]["min"], -MAX_MS)
        self.assertEqual(result["thresholds"]["max_ms"], MAX_MS)
        json.loads(json.dumps(result, allow_nan=False))

    def test_minima_apply_to_each_revision_and_recipe_on_its_own(self):
        def trials(cold, warm, **key):
            return ([row(candidate_ms=1000, reused=False, **key)] * cold
                    + [row(reused=True, **key)] * warm)
        # Plenty of samples in the case as a whole must not cover a thin group.
        mixed = {
            "second revision has no cold run": trials(3, 5) + trials(0, 5, revision="r2"),
            "second revision has two warm runs": trials(1, 3) + trials(1, 2, revision="r2"),
            "second recipe has two warm runs": trials(4, 9) + trials(1, 2, recipe="npm-test"),
        }
        for name, rows in mixed.items():
            with self.subTest(name=name):
                result = self.rejected(rows)
                self.assertEqual(result["reasons"], ["inadequate_samples"])
                groups = result["cases"]["unit"]["groups"]
                self.assertEqual([g["reasons"] for g in groups], [[], ["inadequate_samples"]])
        result = self.rejected(trials(2, 6) + trials(4, 0, recipe="npm-test"))
        self.assertEqual(result["reasons"], ["inadequate_samples", "no_exercised_reuse"])
        self.assertEqual(result["cases"]["unit"]["groups"], [
            {"revision": "r1", "recipe": "cargo-test-lib", "cold": 2, "warm": 6, "reasons": []},
            {"revision": "r1", "recipe": "npm-test", "cold": 4, "warm": 0,
             "reasons": ["inadequate_samples", "no_exercised_reuse"]}])
        full = trials(1, 3) + trials(1, 3, revision="r2") + trials(2, 4, recipe="npm-test")
        self.assertTrue(assess(full)["qualifies"])
        # The same revision and recipe under another case is a separate group.
        other_case = [dict(r, case="other") for r in trials(1, 2)]
        result = self.rejected(trials(1, 3) + other_case)
        self.assertTrue(result["cases"]["unit"]["qualifies"])
        self.assertEqual(result["cases"]["other"]["reasons"], ["inadequate_samples"])

    def test_deterministic_and_does_not_change_its_input(self):
        rows = good("b") + good("a") + [row("a", baseline_status="fail"), None]
        before = deepcopy(rows)
        first = json.dumps(assess(rows), sort_keys=True)
        self.assertEqual(rows, before)
        self.assertEqual(first, json.dumps(assess(deepcopy(rows)), sort_keys=True))
        self.assertEqual(list(assess(rows)["cases"]), ["a", "b"])


if __name__ == "__main__":
    unittest.main()
