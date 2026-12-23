"""Offline suitability checks for exact platform labels and toolchain pins."""
from copy import deepcopy
import unittest

from suitability import assess
from test_suitability import encode, requirements


LINUX_X64 = "x86_64-unknown-linux-gnu"
LINUX_ARM64 = "aarch64-unknown-linux-gnu"
MACOS_ARM64 = "aarch64-apple-darwin"
WINDOWS_X64 = "x86_64-pc-windows-msvc"


def inventory(request):
    return dict(deepcopy(request), observed_at=90, expires_at=120)


def evaluate(request, facts):
    raw = encode(facts)
    return assess(request, raw, authenticate=lambda data: data == raw, now=100, max_age=10)


class PlatformSuitabilityTests(unittest.TestCase):
    def test_target_binds_architecture_os_and_abi(self):
        for kind in ("rust", "npm"):
            for target, other in (
                (LINUX_ARM64, LINUX_X64),
                (MACOS_ARM64, LINUX_ARM64),
                (WINDOWS_X64, "x86_64-pc-windows-gnu"),
            ):
                with self.subTest(kind=kind, target=target, observed=other):
                    request = dict(requirements(kind), target=target)
                    facts = inventory(request)
                    self.assertEqual(evaluate(request, facts),
                                     {"status": "suitable", "reason": "matched"})
                    facts["target"] = other
                    self.assertEqual(evaluate(request, facts),
                                     {"status": "unsuitable", "reason": "target_mismatch"})

    def test_receipt_harness_cannot_repin_to_a_foreign_target(self):
        for target in (LINUX_ARM64, WINDOWS_X64, "x86_64-unknown-linux-musl"):
            with self.subTest(target=target):
                request = requirements("receipt-harness")
                facts = inventory(request)
                facts["target"] = target
                self.assertEqual(evaluate(request, facts),
                                 {"status": "unsuitable", "reason": "target_mismatch"})
                request["target"] = target
                self.assertEqual(evaluate(request, facts),
                                 {"status": "unknown", "reason": "invalid_request"})

    def test_matching_target_still_requires_each_tool_version_and_digest(self):
        for kind, target in (("rust", LINUX_ARM64), ("npm", MACOS_ARM64),
                             ("receipt-harness", LINUX_X64)):
            request = dict(requirements(kind), target=target)
            for tool in sorted(request["tools"]):
                version = "9.8" if tool == "printf" else "1.0.1"
                for field, value in (("version", version), ("sha256", "e" * 64)):
                    with self.subTest(kind=kind, target=target, tool=tool, field=field):
                        facts = inventory(request)
                        facts["tools"][tool][field] = value
                        self.assertEqual(evaluate(request, facts), {
                            "status": "unsuitable", "reason": "tool_mismatch", "tool": tool,
                        })

    def test_uncertain_evidence_overrides_platform_and_tool_mismatches(self):
        request = requirements("rust")
        facts = inventory(request)
        facts["target"] = LINUX_ARM64
        facts["tools"]["rustc"]["version"] = "1.0.1"
        self.assertEqual(evaluate(request, facts),
                         {"status": "unsuitable", "reason": "target_mismatch"})
        self.assertEqual(evaluate(request, dict(facts, observed_at=89)),
                         {"status": "unknown", "reason": "not_fresh"})
        self.assertEqual(evaluate(request, dict(facts, runner="second")),
                         {"status": "unknown", "reason": "scope_mismatch"})
        self.assertEqual(evaluate(request, dict(facts, target=None)),
                         {"status": "unknown", "reason": "invalid_inventory"})
        del facts["tools"]["rustc"]["sha256"]
        self.assertEqual(evaluate(request, facts),
                         {"status": "unknown", "reason": "invalid_inventory"})


if __name__ == "__main__":
    unittest.main()
