"""Offline regressions for ordered build flags and verified archive reuse."""
import json
from pathlib import Path
import tempfile
import unittest

from benchmark import fixture
import preflight


class NormalizedFlagsTests(unittest.TestCase):
    def setup_fixture(self, kind):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.workspace, self.profile = fixture(root, kind)
        self.spec = json.loads(self.profile.read_bytes())
        self.batch = preflight.Batch()

    def prepare(self, flags, reason=None):
        self.profile.write_text(json.dumps({**self.spec, "flags": flags}))
        report = self.batch.prepare(self.spec["kind"], self.workspace, self.profile)
        self.assertEqual(report.get("reason"), reason, report)
        self.assertEqual(report["eligible"], reason is None, report)
        return report

    def assert_reordering_requires_verification(self, before, flags):
        after = self.prepare(flags)
        for key in ("dependency_key", "execution_key"):
            self.assertNotEqual(before[key], after[key])
        self.assertEqual(after["reused_bytes"], 0)
        self.assertEqual(after["counts"], {"verified": 2})

    def test_rust_jobs_normalize_in_place(self):
        self.setup_fixture("rust")
        split = ["-j", "2", "--frozen", "--lib"]
        joined = ["-j2", "--frozen", "--lib"]
        moved = ["--frozen", "--lib", "-j", "2"]
        self.assertEqual(preflight.normalized_flags("rust", split.copy()), joined)
        self.assertEqual(preflight.normalized_flags("rust", moved.copy()),
                         ["--frozen", "--lib", "-j2"])

        cold = self.prepare(split)
        warm = self.prepare(joined)
        for key in ("dependency_key", "execution_key"):
            self.assertEqual(cold[key], warm[key])
        self.assertEqual(warm["counts"], {"reused": 2})
        self.assert_reordering_requires_verification(warm, moved)

    def test_npm_optional_flag_order_matters(self):
        self.setup_fixture("npm")
        required = ["--offline", "--ignore-scripts"]
        original = required + ["--no-audit", "--include=dev"]
        swapped = required + ["--include=dev", "--no-audit"]
        self.assertEqual(preflight.normalized_flags("npm", original.copy()), original)
        self.assertEqual(preflight.normalized_flags("npm", swapped.copy()), swapped)
        self.assert_reordering_requires_verification(self.prepare(original), swapped)

    def test_ambiguous_flags_clear_the_batch(self):
        for kind, valid, invalid in (
            ("rust", ["--frozen", "-j", "2", "--lib"], ["--frozen", "-j", "--lib", "2"]),
            ("npm", ["--offline", "--no-audit", "--ignore-scripts"],
             ["--offline", "--no-audit", "--ignore-scripts", "--no-audit"]),
        ):
            with self.subTest(kind=kind):
                self.setup_fixture(kind)
                cold = self.prepare(valid)
                self.assertTrue(self.batch.inputs)
                blocked = self.prepare(invalid, "invalid_flags")
                self.assertFalse(self.batch.inputs)
                self.assertEqual(blocked["reused_bytes"], 0)
                for key in ("dependency_key", "execution_key", "fingerprint"):
                    self.assertNotIn(key, blocked)
                self.assertEqual(self.prepare(valid), cold)


if __name__ == "__main__":
    unittest.main()
