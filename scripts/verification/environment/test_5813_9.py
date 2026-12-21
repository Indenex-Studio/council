"""Failed authentication must neither endorse nor exclude a runner."""
from copy import deepcopy
import unittest
from unittest.mock import Mock

from suitability import assess
from test_suitability import encode, requirements


class SuitabilityAuthenticationTests(unittest.TestCase):
    def setUp(self):
        self.request = requirements()
        self.facts = dict(deepcopy(self.request), observed_at=90, expires_at=120)

    def check_authentication(self, authenticated):
        # Preserve whitespace so re-encoding the inventory changes the verifier input.
        raw = encode(self.facts) + b"\n"

        def evaluate(verifier):
            result = assess(self.request, raw, authenticate=verifier, now=100, max_age=10)
            verifier.assert_called_once_with(raw)
            return result

        self.assertEqual(evaluate(Mock(return_value=True)), authenticated)
        unknown = {"status": "unknown", "reason": "unauthenticated"}
        for error in (ValueError("bad verifier response"), RuntimeError("private verifier detail")):
            with self.subTest(error=type(error).__name__):
                self.assertEqual(evaluate(Mock(side_effect=error)), unknown)

        for reply in (None, "true", {"verified": True}, (False, "private verifier detail")):
            with self.subTest(reply=reply):
                self.assertEqual(evaluate(Mock(return_value=reply)), unknown)

    def test_unverified_match_cannot_establish_suitability(self):
        self.check_authentication({"status": "suitable", "reason": "matched"})

    def test_unverified_cargo_absence_cannot_exclude_runner(self):
        self.facts["tools"]["cargo"] = None
        self.check_authentication({"status": "unsuitable", "reason": "missing_tool", "tool": "cargo"})


if __name__ == "__main__":
    unittest.main()
