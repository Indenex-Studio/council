"""Synthetic fixtures only. No observed CI, merge or timing data."""

import unittest

from shadow_metrics import Attempt, SyntheticPR, compare, synthetic_example


class ComparisonTests(unittest.TestCase):
    def test_all_outcome_decision_pairs_and_category_totals(self):
        prs, ci, shadow = {}, {}, {}
        for result in ("pass", "fail", "unknown"):
            for decision in ("ShadowReady", "RequireExistingCi", "Blocked", "unknown"):
                key = f"{result}-{decision}"
                category = "docs" if result == "pass" else "code"
                prs[key] = SyntheticPR(category, (key,))
                ci[key] = (Attempt(result),)
                shadow[key] = decision
        report = compare(prs, ci, shadow)
        total = report["overall"]
        self.assertEqual(total["targets"], 12)
        for row in total["matrix"].values():
            self.assertEqual(list(row.values()), [1, 1, 1, 1])
        self.assertEqual(total["unknown_pairs"], 6)
        self.assertEqual(total["confirmed"], 1)
        self.assertEqual(total["false_accepts"], 1)
        self.assertEqual(total["fallback"], 7)
        self.assertEqual(total["blocked"], 3)
        docs, code = (report["by_category"][key] for key in ("docs", "code"))
        self.assertEqual(docs["targets"], 4)
        self.assertEqual(code["false_accepts"], 1)
        for field in ("targets", "unknown_pairs", "confirmed", "false_accepts", "fallback", "blocked"):
            self.assertEqual(docs[field] + code[field], total[field])

    def test_false_accept_blocks_even_after_retry_and_new_revision(self):
        prs = {"p": SyntheticPR("code", ("old", "new"))}
        ci = {"old": (Attempt("fail"), Attempt("pass")), "new": (Attempt("pass"),)}
        report = compare(prs, ci, {"new": "ShadowReady", "old": "ShadowReady"})
        self.assertEqual(report["overall"]["false_accepts"], 1)
        self.assertEqual(report["overall"]["confirmed"], 1)
        self.assertIn("false_accept", report["activation_blockers"])

    def test_fallback_and_blocked_are_never_false_accepts(self):
        prs = {"p": SyntheticPR("code", ("x", "y"))}
        ci = {"x": (Attempt("fail"),), "y": (Attempt("fail"),)}
        report = compare(prs, ci, {"x": "RequireExistingCi", "y": "Blocked"})
        total = report["overall"]
        self.assertEqual((total["fallback"], total["blocked"]), (1, 1))
        self.assertEqual(total["false_accepts"], 0)
        self.assertNotIn("false_accept", report["activation_blockers"])

    def test_missing_sides_never_pair_across_revisions(self):
        prs = {"p": SyntheticPR("code", ("old", "new", "neither"))}
        report = compare(prs, {"old": (Attempt("fail"),)}, {"new": "ShadowReady"})
        self.assertEqual(report["overall"]["unknown_pairs"], 3)
        self.assertEqual(report["overall"]["fallback"], 3)
        self.assertNotIn("false_accept", report["activation_blockers"])
        self.assertIn("unknown_pair", report["activation_blockers"])

    def test_inconclusive_evidence_falls_back(self):
        prs = {"p": SyntheticPR("code", ("t",))}
        for result in (None, "skipped", "cancelled", "Existing", "timeout"):
            with self.subTest(result=result):
                ci = {"t": (Attempt(result), Attempt("pass"))}
                total = compare(prs, ci, {"t": "ShadowReady"})["overall"]
                self.assertEqual(total["matrix"]["unknown"]["ShadowReady"], 1)
                self.assertEqual(total["fallback"], 1)
        total = compare(prs, {"t": (Attempt("pass"),)}, {"t": "ready"})["overall"]
        self.assertEqual(total["matrix"]["pass"]["unknown"], 1)
        self.assertEqual(total["fallback"], 1)

    def test_no_fixture_can_authorize_activation(self):
        prs = {"p": SyntheticPR("docs", ("t",))}
        clean = compare(prs, {"t": (Attempt("pass"),)}, {"t": "ShadowReady"})
        for report in (compare({}, {}, {}), clean):
            self.assertEqual(report["kind"], "simulated")
            self.assertEqual(report["activation_blockers"], ["synthetic_only"])

    def test_ambiguous_or_unlisted_targets_rejected(self):
        pr = SyntheticPR("docs", ("t",))
        with self.assertRaises(ValueError):
            compare({"p": SyntheticPR("docs", (" ",))}, {}, {})
        with self.assertRaises(ValueError):
            compare({"p": pr, "other": pr}, {}, {})
        with self.assertRaises(ValueError):
            compare({"p": pr}, {"stale": (Attempt("pass"),)}, {})
        with self.assertRaises(ValueError):
            compare({"p": pr}, {}, {"stale": "ShadowReady"})


class MeasurementTests(unittest.TestCase):
    def test_charge_all_attempts_and_unmerged_work_once(self):
        report = synthetic_example()
        total = report["overall"]
        self.assertEqual((total["attempts"], total["retries"]), (5, 1))
        self.assertEqual((total["prs"], total["merged_prs"]), (3, 2))
        self.assertEqual(total["runner"]["total_ms"], 240_000)
        self.assertEqual(total["runner_minutes_per_merged_pr"], 2)
        self.assertEqual(total["local_overhead"]["total_ms"], 150)
        self.assertEqual(total["ci_latency"]["total_ms"], 160_000)
        self.assertEqual(total["local_overhead"]["median_ms"], 50)
        self.assertEqual(total["local_overhead"]["p99_ms"], 80)
        code = report["by_category"]["code"]
        self.assertEqual(code["retries"], 1)
        self.assertEqual(code["runner_minutes_per_merged_pr"], 3.5)
        self.assertEqual(code["local_overhead"]["median_ms"], 65)
        self.assertEqual(total["runner"]["median_ms"], 60_000)
        self.assertEqual(total["runner"]["p99_ms"], 150_000)
        self.assertIn("false_accept", report["activation_blockers"])

    def test_nearest_rank_p99_excludes_one_outlier_at_100_prs(self):
        prs = {str(i): SyntheticPR("code", (str(i),), True, i, i * 2) for i in range(100, 0, -1)}
        ci = {key: (Attempt("pass", int(key) * 3),) for key in prs}
        total = compare(prs, ci, {})["overall"]
        for name, factor in (("local_overhead", 1), ("ci_latency", 2), ("runner", 3)):
            self.assertEqual(total[name]["median_ms"], 50.5 * factor)
            self.assertEqual(total[name]["p99_ms"], 99 * factor)

    def test_unknown_time_is_independent_of_outcome_and_zero(self):
        prs = {"p": SyntheticPR("code", ("x",), True, 0), "q": SyntheticPR("code", ("y",), False)}
        for missing in ((), (Attempt("fail"), Attempt("pass", 1))):
            total = compare(prs, {"x": (Attempt("pass", 0),), "y": missing}, {})["overall"]
            self.assertIsNone(total["runner_minutes_per_merged_pr"])
            for name in ("runner", "local_overhead"):
                self.assertEqual(total[name], dict(known_prs=1, missing_prs=1, total_ms=None,
                                                   median_ms=0, p99_ms=0))
            self.assertIsNone(total["ci_latency"]["p99_ms"])
        total = compare(prs, {"x": (Attempt("pass", 0),), "y": (Attempt(None, 0),)}, {})["overall"]
        self.assertEqual(total["runner_minutes_per_merged_pr"], 0)
        self.assertIsNone(total["local_overhead"]["total_ms"])

    def test_no_merges_and_unknown_merge_status_have_no_ratio(self):
        ci = {"x": (Attempt("pass", 60_000),), "y": (Attempt("fail", 30_000),)}
        for a, b in ((False, False), (True, None)):
            prs = {"p": SyntheticPR("code", ("x",), a), "q": SyntheticPR("docs", ("y",), b)}
            total = compare(prs, ci, {})["overall"]
            self.assertEqual(total["runner"]["total_ms"], 90_000)
            self.assertIsNone(total["runner_minutes_per_merged_pr"])
        empty = compare({}, {}, {})["overall"]
        self.assertIsNone(empty["runner"]["median_ms"])
        self.assertIsNone(empty["runner_minutes_per_merged_pr"])

    def test_invalid_meters_cannot_cancel_out(self):
        for bad in (-1, True, 1.5):
            with self.assertRaises(ValueError):
                compare({"p": SyntheticPR("code", ("t",), True)},
                        {"t": (Attempt("fail", bad), Attempt("pass", 2))}, {})
            with self.assertRaises(ValueError):
                compare({"p": SyntheticPR("code", ("t",), True, bad)}, {}, {})
