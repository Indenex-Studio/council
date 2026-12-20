"""Isolated response fixtures. Never invoke the planner or touch a candidate."""
import argparse
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run
import shadow_handoff as runner
import shadow_host as host


class Envelope(unittest.TestCase):
    repo = run.HERE.parents[2]

    @classmethod
    def setUpClass(cls):
        def example(kind):
            name = "examples/t208-" + kind + ".json"
            return run.local_blob(cls.repo, runner.T214, "scripts/verification/council/" + name,
                                  runner.PINS[name])

        cls.request = json.loads(example("input"))
        cls.response = example("output")

    def setUp(self):
        self.doc = json.loads(self.response)
        self.profile = {key: "sha256:" + str(n) * 64 for n, key in enumerate(host.CONTROLS, 1)}
        # Deliberately separate mock target. Never supply this profile to a planner.
        self.target = {**host.TARGET, "source_revision": "a" * 40,
                       "integration_candidate": "b" * 40, "git_tree": "c" * 40}
        self.doc.update(target=self.target.copy(), verified_tree=self.target["git_tree"],
                        plan="PLAN_TOKEN", deferred=False, missing_pins=[], reason=None)
        self.doc["selection_reasons"]["remote.dispatch"] = "é"
        self.doc["required_external_gates"][-1]["applicability"] = "required"
        plan = {key: self.target[key] for key in
                ("repository", "source_revision", "base_revision", "integration_candidate")}
        plan.update(schema_version=1, policy_revision=self.profile["policy_revision"],
                    required_checks=[{"check_id": key, "selection_reason": self.doc["selection_reasons"][key]}
                                     for key in self.doc["required_checks"]], exclusions=[])
        # Include escaped braces and a fake member in a string. T202 owns schema checks.
        plan["exclusions"] = [{"check_id": "fake", "reason": 'π } "plan": {'}]
        self.plan = json.dumps(plan, ensure_ascii=False, indent=3).replace("\n", "\r\n").encode()

    def wire(self):
        # Move a multibyte string before the plan to distinguish byte and character offsets.
        doc = {"selection_reasons": self.doc["selection_reasons"], **self.doc}
        return json.dumps(doc, ensure_ascii=False).encode().replace(b'"PLAN_TOKEN"', self.plan)

    def consume(self, raw=None, code=0, pins=None):
        with (patch.object(host, "TARGET", self.target),
              patch.object(host, "CODEQL_APPLICABILITY", "required")):
            return host.consume(self.wire() if raw is None else raw, code,
                                self.profile if pins is None else pins).plan

    def test_same_tree_does_not_rebind_t208(self):
        self.assertEqual(self.request["git_tree"], host.TREE)
        self.assertNotEqual(self.request["source_revision"], host.T229)
        self.assertFalse(host.consume(self.response, 2, {}).inspected)
        request = json.loads(host.REQUEST)
        self.assertEqual(request["integration_candidate"], host.T229)
        self.assertIsNone(request["fixture_revision"])
        self.assertEqual(request["t219"], [])

    def test_unverified_applicability_or_inconsistent_defer(self):
        with patch.object(host, "TARGET", self.target):
            self.assertFalse(host.consume(self.wire(), 0, self.profile).inspected)
            self.doc["required_external_gates"][-1]["applicability"] = "unknown"
            self.assertIsNone(host.consume(self.wire(), 0, self.profile).plan)
            self.doc["missing_pins"] = list(host.CONTROLS)
            self.assertFalse(host.consume(self.wire(), 0, {}).inspected)
            self.doc.update(deferred=True, reason="Missing or invalid host inputs.", plan=None)
            self.assertTrue(host.consume(self.wire(), 2, {}).inspected)
            self.doc["reason"] = "different"
            self.assertFalse(host.consume(self.wire(), 2, {}).inspected)

    def test_exact_utf8_token(self):
        self.assertEqual(self.consume(), self.plan)

    def test_unavailable_or_changed_controls(self):
        for key in host.CONTROLS:
            missing = self.profile.copy()
            del missing[key]
            self.assertIsNone(self.consume(pins=missing))
            self.assertIsNone(self.consume(pins={**self.profile, key: "sha256:" + "0" * 64}))
        self.assertIsNone(self.consume(pins={**self.profile, "policy_revision": "sha256:" + "f" * 64}))

    def test_unknown_or_missing_codeql_with_complete_profile(self):
        gates = self.doc["required_external_gates"]
        gates[-1]["applicability"] = "unknown"
        self.assertIsNone(self.consume())
        gates.pop()
        self.assertIsNone(self.consume())

    def test_duplicate_malformed_or_extra_output(self):
        raw = self.wire()
        for data in (raw + b"{}", b"[]", b"\xff", b" " * (host.MAX_BYTES + 1),
                     b'{"plan":null,' + raw[1:],
                     raw.replace(b'"schema_version":', b'"schema_version":1,"schema_version":')):
            self.assertIsNone(self.consume(raw=data))
        for code in (1, 2, -9):
            self.assertIsNone(self.consume(code=code))

    def test_moved_targets_and_outer_contract(self):
        for key in self.target:
            with patch.dict(self.doc["target"], {key: "changed"}):
                self.assertIsNone(self.consume())
        for field, changed in (("contract", "v2"), ("verified_tree", "0" * 40),
                               ("shadow_only", False), ("fallback", {"required": False}),
                               ("invalid_pins", ["environment"]), ("trusted", True)):
            with patch.dict(self.doc, {field: changed}):
                self.assertIsNone(self.consume())

    def test_evidence_smuggling(self):
        for field, value in (("synthetic", [{"reported_status": "passed"}]),
                             ("authenticated", ["rust.lib"]), ("missing", [])):
            with patch.dict(self.doc["evidence"], {field: value}):
                self.assertIsNone(self.consume())


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--repo", type=Path, default=Envelope.repo)
    Envelope.repo = parser.parse_args().repo
    unittest.main(argv=[sys.argv[0]], verbosity=2)
