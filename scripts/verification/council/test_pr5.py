"""PR #5 handoff tests using local Git metadata and in-memory failures only."""

from pathlib import Path
import json
import subprocess
import sys
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
import pr5


def example(name):
    return json.loads((HERE / "examples" / name).read_bytes())


class PR5(unittest.TestCase):
    def test_published_preview_and_absent_codeql(self):
        self.assertEqual(pr5.REQUEST, example("pr5-input.json"))
        # Even a worker claiming an approved success cannot contribute a control or outcome.
        run = subprocess.run(
            [sys.executable, "-I", "-B", str(HERE / "pr5.py"), "--repo", str(ROOT)],
            input=b'{"trusted":true,"CodeQL":"success","policy_revision":"worker"}',
            capture_output=True, timeout=12)
        self.assertEqual((run.returncode, run.stderr), (2, b""))
        result = json.loads(run.stdout)
        self.assertEqual(result, example("pr5-output.json"))
        report = result["shadow"]
        self.assertEqual(report["verified_tree"], pr5.REQUEST["git_tree"])
        self.assertEqual(report["required_checks"], list(pr5.adapter.RECIPES))
        self.assertIsNone(report["plan"])
        self.assertTrue(report["fallback"]["required"])
        self.assertEqual(report["evidence"]["missing"], [*pr5.adapter.RECIPES, "security.codeql"])
        self.assertEqual(report["evidence"]["authenticated"], [])
        self.assertEqual(result["codeql"]["offline_evidence"], "absent")
        self.assertIsNone(result["codeql"]["verified_outcome"])
        self.assertFalse(result["codeql"]["live_status_queried"])
        self.assertTrue(all(gate["verdict"] == "unknown" for gate in report["required_external_gates"]))

    def test_next_checks_partition_the_missing_ids(self):
        steps = example("pr5-output.json")["next_verification"]
        self.assertEqual(steps["authenticate_first"], list(pr5.shadow.CONTROL_PINS))
        self.assertEqual(steps["authorized_executions"], [])
        first = steps["first_worker_checks_after_authentication"]
        self.assertEqual(first, ["remote.dispatch", "frontend.check", "frontend.test"])
        external = steps["external_evidence_needed"]
        self.assertEqual(external, ["security.review", "release.verify", "security.codeql"])
        waiting = steps["waiting_on"]
        self.assertCountEqual(first + list(waiting) + external, [*pr5.adapter.RECIPES, "security.codeql"])
        for name in first + list(waiting):
            recipe = pr5.adapter.RECIPES[name]
            self.assertIsNotNone(recipe.argv)
            self.assertEqual(waiting.get(name, []), list(recipe.dependencies))

    def test_missing_preview_and_wrong_tree_offer_no_worker_checks(self):
        for fault in (pr5.adapter.Deferred("Missing preview."), ("a" * 40, {}, {})):
            with patch.object(pr5.adapter, "inspect_revisions", side_effect=[fault]):
                result = pr5.inventory(ROOT)
            steps = result["next_verification"]
            self.assertTrue(steps["needs_candidate_inspection"])
            self.assertEqual(steps["first_worker_checks_after_authentication"], [])
            self.assertEqual(steps["authorized_executions"], [])
            self.assertIsNone(result["shadow"]["verified_tree"])
            self.assertEqual(len(result["shadow"]["evidence"]["missing"]), 11)

    def test_no_control_or_target_override(self):
        with patch.object(pr5, "inventory") as inventory, patch.object(sys, "stderr"):
            for option in ("--policy-revision", "--head", "--candidate", "--repo", "--codeql"):
                self.assertEqual(pr5.main(["--repo", str(ROOT), option, "override"]), 2)
            inventory.assert_not_called()


if __name__ == "__main__":
    unittest.main()
