"""Focused local Git and in-memory host checks. No candidate or harness execution."""

from dataclasses import replace
import json
from pathlib import Path
import subprocess
import sys
import unittest
from unittest.mock import Mock, patch

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(HERE))
import preflight as p


class Published(unittest.TestCase):
    def test_t229_no_pins_or_approvals_from_git(self):
        command = [sys.executable, "-I", "-B", str(HERE / "preflight.py"), "--repo", str(ROOT)]
        run = subprocess.run(command, input=b'{"trusted":true}', capture_output=True, timeout=12)
        self.assertEqual((run.returncode, run.stderr), (2, b""))
        report = json.loads(run.stdout)
        self.assertIsNone(report["inspection_issue"])
        facts = report["observable_fingerprints"]
        self.assertEqual(set(facts["declarations"]), set(p.DECLARATIONS))
        self.assertEqual(facts["source_tree"],
                         "sha256:e0f628de7319de542a5be577769abe77e77d578f506335ed187f9fb05f282b3d")
        self.assertEqual(set(report["control_inputs"]), set(p.shadow.CONTROL_PINS))
        for item in report["control_inputs"].values():
            self.assertEqual(item["status"], "missing")
            self.assertIsNone(item["authenticated_digest"])
        result = report["shadow"]
        self.assertEqual(result["target"]["integration_candidate"], p.HEAD)
        self.assertEqual(result["verified_tree"], p.TREE)
        self.assertIsNone(result["plan"])
        self.assertTrue(result["fallback"]["required"])
        self.assertEqual(result["required_checks"], list(p.adapter.RECIPES))
        self.assertEqual(result["evidence"]["authenticated"], [])
        advisory = report["advisory"]
        self.assertTrue(advisory["advisory_only"])
        self.assertFalse(advisory["authenticated"])
        self.assertEqual(list(advisory["remaining"]), result["evidence"]["missing"])
        self.assertEqual(len(advisory["remaining"]), 11)
        observed = advisory["reported_selected"]
        self.assertEqual(observed["frontend.test"], {"count": 100, "selector_reference": None})
        self.assertEqual(observed["rust.lib"]["selector_reference"]["count"], 13)

    def test_reject_control_overrides(self):
        with patch.object(p, "preflight") as inspect, patch.object(sys, "stderr"):
            for name in ("--policy-revision", "--environment", "--toolchain", "--dependencies",
                         "--runner-record", "--target"):
                self.assertEqual(p.main(["--repo", str(ROOT), name, "worker-claim"]), 2)
            inspect.assert_not_called()

    def test_missing_selector_bytes_cannot_change_a_gate(self):
        result = {"verified_tree": p.TREE, "evidence": {"missing": list(p.GAPS)}}
        with patch.object(p.shadow, "fixture_blob", side_effect=p.adapter.Deferred()):
            observed = p.advisory(ROOT, result)
        self.assertIsNone(observed["reported_selected"]["rust.lib"]["selector_reference"])
        self.assertEqual(observed["remaining"], p.GAPS)

    def test_reject_host_drift_and_changed_candidate_declarations(self):
        git = p.adapter.git

        def change(repo, *args, **kwargs):
            data = git(repo, *args, **kwargs)
            if args[0] == "ls-tree" and args[2] == p.HEAD:
                return data.replace(b"100644", b"100755", 1)
            return data

        with patch.object(p.adapter, "git", side_effect=change):
            with self.assertRaises(p.adapter.Deferred):
                p.fingerprints(ROOT)
        with patch.object(p.Path, "open", side_effect=OSError("private")):
            report = p.preflight(ROOT)
        self.assertIsNone(report["observable_fingerprints"])
        self.assertIsNone(report["shadow"]["plan"])
        self.assertNotIn("private", json.dumps(report))


class SyntheticHost(unittest.TestCase):
    """Mock an independently enrolled byte registry, never a real T229 approval."""

    def setUp(self):
        self.facts = {"test": "synthetic"}
        self.host = p.Host("test", "isolated", "runner", "snapshot", 7, 100, 10, {}, None, None)
        approved = {}
        for key in p.shadow.CONTROL_PINS:
            manifest = ("fixture " + key).encode()
            scope = p.binding(self.host, self.facts, key, approved.get("policy_revision"))
            self.host.records[key] = p.Record(scope, 95, 110, manifest)
            approved[key] = p.sha(manifest)
        policy = self.host.records["policy_revision"]
        runner = {record: approved[k] for k, record in self.host.records.items() if record != policy}
        self.host = replace(self.host, verify_policy={policy: approved["policy_revision"]}.get,
                            verify_runner=runner.get)
        self.approved = approved

    def test_independent_policy_then_runner(self):
        pins, status = p.control_inputs(self.host, self.facts)
        self.assertEqual(pins, self.approved)
        self.assertEqual(set(status.values()), {"authenticated"})
        for facts in (None, {"test": "drift"}):
            self.assertFalse(p.control_inputs(self.host, facts)[0])

    def test_missing_policy_wrong_issuer_and_replay(self):
        for changed in ({"verify_policy": self.host.verify_runner}, {"records": {"trusted": True}},
                        {"project": "other"}, {"runner": "other"}, {"snapshot": "new"},
                        {"trust_domain": "different"}, {"head_generation": 8}, {"now": 94},
                        {"now": 106}, {"now": 110, "max_age": 30}, {"now": True},
                        {"verify_policy": Mock(side_effect=ValueError("private"))}):
            with self.subTest(fields=list(changed)):
                pins, status = p.control_inputs(replace(self.host, **changed), self.facts)
                self.assertFalse(pins)
                self.assertNotIn("private", str(status))

    def test_lost_candidate_discards_previously_verified_controls(self):
        first = {"verified_tree": p.TREE}
        lost = {"verified_tree": None, "plan": None, "deferred": True,
                "evidence": {"missing": list(p.GAPS)}}
        with patch.object(p, "fingerprints", return_value=self.facts), \
                patch.object(p.shadow, "observe", side_effect=[first, lost]) as observe:
            report = p.preflight(ROOT, self.host)
        self.assertEqual(observe.call_count, 2)
        self.assertEqual(report["inspection_issue"], "candidate_unavailable_on_recheck")
        self.assertIsNone(report["observable_fingerprints"])
        self.assertEqual(report["shadow"]["missing_pins"], list(p.shadow.CONTROL_PINS))
        self.assertTrue(all(item["authenticated_digest"] is None
                            for item in report["control_inputs"].values()))

    def test_partial_wrong_purpose_oversize_and_substitution(self):
        records = self.host.records
        for bad in (records["toolchain"], {"status": "passed", "approved": True},
                    replace(records["environment"], manifest=b""),
                    replace(records["environment"], manifest=b"x" * (2**20 + 1)),
                    replace(records["environment"], manifest=b"altered")):
            host = replace(self.host, records=records | {"environment": bad},
                           verify_runner=Mock(return_value=self.approved["environment"]))
            pins, _ = p.control_inputs(host, self.facts)
            self.assertEqual(set(pins), {"policy_revision"})
        pins, status = p.control_inputs(replace(self.host, records={"toolchain": records["toolchain"]}),
                                        self.facts)
        self.assertFalse(pins)
        self.assertEqual(status["toolchain"], "missing_policy")


if __name__ == "__main__":
    unittest.main()
