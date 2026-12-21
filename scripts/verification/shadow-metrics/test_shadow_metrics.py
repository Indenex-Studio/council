"""Synthetic fixtures only. No observed CI, merge or timing data."""

import unittest

from shadow_metrics import SyntheticPR, compare


class ComparisonTests(unittest.TestCase):
    def test_all_outcome_decision_pairs_and_category_totals(self):
        prs, ci, shadow = {}, {}, {}
        for result in ("pass", "fail", "unknown"):
            for decision in ("ShadowReady", "RequireExistingCi", "Blocked", "unknown"):
                key = f"{result}-{decision}"
                category = "docs" if result == "pass" else "code"
                prs[key] = SyntheticPR(category, (key,))
                ci[key] = (result,)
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
        ci = {"old": ("fail", "pass"), "new": ("pass",)}
        report = compare(prs, ci, {"new": "ShadowReady", "old": "ShadowReady"})
        self.assertEqual(report["overall"]["false_accepts"], 1)
        self.assertEqual(report["overall"]["confirmed"], 1)
        self.assertIn("false_accept", report["activation_blockers"])

    def test_missing_sides_never_pair_across_revisions(self):
        prs = {"p": SyntheticPR("code", ("old", "new", "neither"))}
        report = compare(prs, {"old": ("fail",)}, {"new": "ShadowReady"})
        self.assertEqual(report["overall"]["unknown_pairs"], 3)
        self.assertEqual(report["overall"]["fallback"], 3)
        self.assertNotIn("false_accept", report["activation_blockers"])
        self.assertIn("unknown_pair", report["activation_blockers"])

    def test_inconclusive_evidence_falls_back(self):
        prs = {"p": SyntheticPR("code", ("t",))}
        for result in (None, "skipped", "cancelled", "Existing", "timeout"):
            with self.subTest(result=result):
                total = compare(prs, {"t": (result, "pass")}, {"t": "ShadowReady"})["overall"]
                self.assertEqual(total["matrix"]["unknown"]["ShadowReady"], 1)
                self.assertEqual(total["fallback"], 1)
        total = compare(prs, {"t": ("pass",)}, {"t": "ready"})["overall"]
        self.assertEqual(total["matrix"]["pass"]["unknown"], 1)
        self.assertEqual(total["fallback"], 1)

    def test_no_fixture_can_authorize_activation(self):
        prs = {"p": SyntheticPR("docs", ("t",))}
        for report in (compare({}, {}, {}), compare(prs, {"t": ("pass",)}, {"t": "ShadowReady"})):
            self.assertEqual(report["kind"], "simulated")
            self.assertEqual(report["activation_blockers"], ["synthetic_only"])

    def test_ambiguous_or_unlisted_targets_rejected(self):
        pr = SyntheticPR("docs", ("t",))
        with self.assertRaises(ValueError):
            compare({"p": pr, "other": pr}, {}, {})
        with self.assertRaises(ValueError):
            compare({"p": pr}, {"stale": ("pass",)}, {})
        with self.assertRaises(ValueError):
            compare({"p": pr}, {}, {"stale": "ShadowReady"})
