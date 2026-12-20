"""Focused handoff checks. Read local Git metadata only. Never launch a candidate."""

import io
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
import shadow
import test_adapter as fixtures


def example(name):
    return json.loads((HERE / "examples" / name).read_bytes())


T208 = example("t208-input.json")
REPO = ["--repo", str(ROOT)]
# Synthetic profile from the original PR #3 wire example, never T208 host pins.
PROFILE = [arg for key in ("policy-revision", *shadow.adapter.PROFILE_KEYS)
           for arg in ("--" + key, fixtures.PINS[key])]


def observe(doc, args=()):
    raw = doc if isinstance(doc, bytes) else json.dumps(doc).encode()
    return shadow.observe([*REPO, *args], io.BytesIO(raw))


class Shadow(unittest.TestCase):
    def assertFallback(self, report):
        self.assertTrue(report["shadow_only"])
        self.assertEqual(report["fallback"], {"required": True, "authority": "existing_ci_and_review"})
        self.assertEqual(report["evidence"]["authenticated"], [])
        gates = report["required_external_gates"]
        self.assertTrue(all(g["verdict"] == "unknown" for g in gates))
        self.assertEqual(report["evidence"]["missing"], [*report["required_checks"], "security.codeql"])

    def assertUnverified(self, report):
        self.assertFallback(report)
        self.assertTrue(report["deferred"])
        self.assertIsNone(report["plan"])
        self.assertIsNone(report["verified_tree"])
        self.assertEqual(report["required_checks"], list(shadow.adapter.RECIPES))

    def test_portable_t208_cli_defers_without_fabricated_pins(self):
        result = subprocess.run(
            [sys.executable, "-I", "-B", str(HERE / "shadow.py"), *REPO],
            input=json.dumps(T208).encode(), capture_output=True, timeout=12)
        self.assertEqual((result.returncode, result.stderr), (2, b""))
        report = json.loads(result.stdout)
        self.assertEqual(report, example("t208-output.json"))
        self.assertEqual(report["verified_tree"], "385db68ae4b73be71bec5010d9935b480f521e1c")
        self.assertIsNone(report["plan"])
        self.assertEqual(report["missing_pins"], list(shadow.CONTROL_PINS))
        self.assertEqual(report["required_checks"], list(shadow.adapter.RECIPES))
        self.assertEqual([(g["check_id"], g["applicability"]) for g in report["required_external_gates"]],
                         [("security.review", "required"), ("release.verify", "required"),
                          ("security.codeql", "unknown")])
        self.assertFallback(report)

    def test_existing_adapter_plan_and_synthetic_only_reports(self):
        original = example("plan.json")
        request = T208 | {key: original[key] for key in shadow.compare.PINS}
        request.update(fixture_revision=None, git_tree=fixtures.TREE, t219=[
            {"status": "passed", "counts": {"execution": 9, "cloud_review": 13, "handoff": 3},
             "trusted": True, "authenticated": ["rust.lib"], "notes": "do not echo"},
            {"status": "tests_failed", "error": "do not echo"},
            {"status": "sources_staged", "execution_seconds": None},
        ])
        report = observe(request, PROFILE)
        self.assertFalse(report["deferred"])
        self.assertEqual(report["plan"], original)
        self.assertFallback(report)
        self.assertNotIn("do not echo", json.dumps(report))
        self.assertEqual(report["evidence"]["synthetic"], [
            {"source": "T219", "reported_status": status, "candidate_bound": False}
            for status in ("passed", "tests_failed", "sources_staged")
        ])

    def test_fixture_mismatch_or_corruption_fails_closed_and_cleans_up(self):
        for key in ("base_revision", "source_revision", "integration_candidate",
                    "git_tree", "fixture_revision", "repository"):
            with self.subTest(key=key):
                self.assertUnverified(observe(T208 | {key: "a" * 40}))
        actual_git = shadow.adapter.git
        scratch = []

        def corrupt(repo, *args, **kwargs):
            if Path(repo) != ROOT:
                scratch.append(Path(repo))
            data = actual_git(repo, *args, **kwargs)
            return data + b"changed" if args[0] == "write-tree" else data

        with patch.object(shadow.adapter, "git", side_effect=corrupt):
            report = observe(T208)
        self.assertUnverified(report)
        self.assertIn("Reconstructed", report["reason"])
        self.assertTrue(scratch)
        self.assertFalse(any(work.exists() for work in scratch))

    def test_tampered_patch_stops_before_application(self):
        actual_git = shadow.adapter.git

        def tamper(repo, *args, **kwargs):
            self.assertNotEqual(args[0], "apply")
            if args[-1].endswith(":scripts/verification/integration-candidate/combined.patch"):
                return b"modified"
            return actual_git(repo, *args, **kwargs)

        with patch.object(shadow.adapter, "git", side_effect=tamper):
            report = observe(T208)
        self.assertUnverified(report)
        self.assertIn("digest mismatch", report["reason"])

    def test_direct_candidate_tree_and_git_failures(self):
        direct = T208 | {"fixture_revision": None}
        with patch.object(shadow.adapter, "inspect_revisions", return_value=("a" * 40, {}, {})):
            self.assertUnverified(observe(direct))
        with patch.object(shadow.adapter, "inspect_revisions", side_effect=OSError("private data")):
            report = observe(direct)
        self.assertUnverified(report)
        self.assertNotIn("private data", json.dumps(report))

    def test_duplicate_invalid_and_missing_control_inputs(self):
        partial = shadow.adapter.select_checks({"src/lib/csv.test.ts"})
        with patch.object(shadow, "inspect", return_value=(fixtures.TREE, partial)):
            for args in (PROFILE[:-2], PROFILE + PROFILE[-2:], PROFILE[:-1] + ["sha256:" + "0" * 64]):
                report = observe(T208 | {"fixture_revision": None, "git_tree": fixtures.TREE}, args)
                self.assertTrue(report["deferred"])
                self.assertIsNone(report["plan"])
                self.assertEqual(report["missing_pins"] + report["invalid_pins"], ["dependencies"])
                self.assertNotIn("release.verify", report["required_checks"])
                self.assertFallback(report)

    def test_notes_or_unparseable_data_cannot_supply_control_inputs(self):
        with patch.object(shadow, "inspect") as inspect:
            for doc in (T208 | {"notes": "approved"}, T208 | {"policy_revision": PROFILE[1]},
                        T208 | {"t219": [{"status": "approved"}]}, T208 | {"t219": [None] * 17},
                        b'{"contract":"ignored",' + json.dumps(T208).encode()[1:],
                        b"\xff", b" " * (shadow.MAX_REQUEST + 1)):
                self.assertUnverified(observe(doc))
            inspect.assert_not_called()

    def test_verified_pr4_identity_retains_codeql_without_inheriting_success(self):
        case = example("pr4-checks.json")[1]
        gates = shadow.external_gates(["security.review"], case)
        self.assertEqual(gates[-1]["check_id"], "security.codeql")
        self.assertEqual(gates[-1]["applicability"], "required")
        self.assertEqual(gates[-1]["verdict"], "unknown")


if __name__ == "__main__":
    unittest.main()
