"""Ambiguous tool pins must invalidate the whole collector approval before I/O."""
from dataclasses import replace
import json
from pathlib import Path
import unittest
from unittest.mock import patch

from collector import Approval, Scope, ToolPin, collect
from test_suitability import requirements


class CollectorPinTests(unittest.TestCase):
    def setUp(self):
        spec = requirements("npm")
        self.scope = Scope(spec["kind"], spec["project"], spec["runner"], spec["trust_domain"],
                           spec["target"], spec["policy_sha256"], "request-1")
        # Neither the path nor the placeholder descriptor may be consulted.
        pins = {name: ToolPin(Path("/fixture/bin") / name, 42, pin["sha256"])
                for name, pin in spec["tools"].items()}
        self.approval = Approval(self.scope, 90, 120, pins)

    def assert_rejected_before_io(self, reason, clock=lambda: 100):
        with patch("os.open") as opened, patch("os.fstat") as fstat, \
                patch("os.stat") as stat, patch("os.read") as read:
            raw = collect(self.scope, approval=self.approval, clock=clock)
        self.assertEqual(json.loads(raw), {"status": "unknown", "reason": reason})
        for operation in (opened, fstat, stat, read):
            operation.assert_not_called()

    def test_duplicate_tool_under_both_required_names(self):
        # A dict cannot retain repeated keys. Keep both names but pin node twice.
        node = self.approval.tools["node"]
        for duplicate in (node, replace(node, sha256="e" * 64)):
            with self.subTest(conflicting_digest=duplicate.sha256 != node.sha256):
                self.approval.tools["npm"] = duplicate
                self.assert_rejected_before_io("not_approved")

    def test_node_case_variant_cannot_replace_npm(self):
        # Both basenames match their keys and the pin count is still correct.
        pins = self.approval.tools
        node = pins["node"]
        del pins["npm"]
        pins["Node"] = replace(node, path=node.path.with_name("Node"), sha256="e" * 64)
        self.assert_rejected_before_io("not_approved")

    def test_conflicting_digest_after_approval_validation(self):
        pins = self.approval.tools
        original = pins["node"]

        def change_pin():
            # The first clock read follows validation of the complete pin set.
            pins["node"] = replace(original, sha256="e" * 64)
            return 100

        self.assert_rejected_before_io("not_current", clock=change_pin)
        self.assertNotEqual(pins["node"].sha256, original.sha256)


if __name__ == "__main__":
    unittest.main()
