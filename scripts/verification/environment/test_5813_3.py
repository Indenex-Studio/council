"""Ambiguous profile JSON must block even an otherwise exact archive hit."""
import json
from pathlib import Path
import tempfile
import unittest

from benchmark import fixture
import preflight


class ProfileJsonTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.workspace, self.profile = fixture(root, "rust")
        self.pins, _ = preflight.inventory("rust", self.workspace)
        spec = json.loads(self.profile.read_bytes())
        spec["runner"] = "1"  # A valid label, distinct from the JSON number 1.
        self.valid = json.dumps(spec, separators=(",", ":")).encode()

    def with_runner(self, token):
        return self.valid.replace(b'"runner":"1"', b'"runner":' + token, 1)

    def check_blocked(self, raw, *reasons):
        batch = preflight.Batch()

        def prepare(data):
            self.profile.write_bytes(data)
            return batch.prepare("rust", self.workspace, self.profile, details=True)

        cold = prepare(self.valid)
        self.assertTrue(cold["eligible"], cold)
        self.assertGreater(cold["verified_bytes"], 0)
        warm = prepare(self.valid)
        self.assertTrue(warm["eligible"], warm)
        self.assertEqual(warm["reused_bytes"], cold["verified_bytes"])
        self.assertTrue(batch.inputs)

        report = prepare(raw)
        with self.assertRaises(preflight.Blocked) as error:
            preflight.environment("rust", self.workspace, self.pins, self.profile, None)
        self.assertIn(str(error.exception), reasons)
        self.assertEqual(report.get("reason"), str(error.exception), report)
        self.assertFalse(report["eligible"])
        self.assertFalse(batch.inputs)
        self.assertEqual((report["verified_bytes"], report["reused_bytes"]), (0, 0))
        self.assertEqual({obj["status"] for obj in report["objects"].values()}, {"unchecked"})
        for key in ("dependency_key", "execution_key", "fingerprint"):
            self.assertNotIn(key, report)
        self.assertEqual(prepare(self.valid), cold)

    def test_duplicate_keys_cannot_shadow_valid_profile_fields(self):
        # A last-key-wins decoder would recover the exact warm profile.
        for key, extra in (
            (b'"runner"', br'"runn\u0065r":"other",'),
            (b'"version"', b'"version":"9.9.9",'),
        ):
            with self.subTest(key=key):
                raw = self.valid.replace(key, extra + key, 1)
                self.assertEqual(json.loads(raw), json.loads(self.valid))
                with self.assertRaisesRegex(preflight.Blocked, "^duplicate_key$"):
                    preflight.parse_json(raw)
                self.check_blocked(raw, "duplicate_key")

    def test_nonfinite_constants_are_invalid_json(self):
        for token in (b"NaN", b"Infinity", b"-Infinity"):
            with self.subTest(token=token):
                raw = self.with_runner(token)
                with self.assertRaisesRegex(preflight.Blocked, "^invalid_json$"):
                    preflight.parse_json(raw)
                self.check_blocked(raw, "invalid_json")

    def test_scope_labels_require_strings(self):
        for token in (b"1", b"1.0", b"true", b"false", b"null"):
            with self.subTest(token=token):
                self.check_blocked(self.with_runner(token), "invalid_scope")

    def test_64_digit_number_is_not_a_digest_string(self):
        spec = json.loads(self.valid)
        spec["policy_sha256"] = int("1" * 64)
        self.check_blocked(json.dumps(spec).encode(), "invalid_profile")

    def test_exponent_overflow_cannot_supply_a_runner(self):
        # Ordinary JSON numbers can overflow without invoking parse_constant.
        for token in (b"1e999", b"-1e999"):
            with self.subTest(token=token):
                self.check_blocked(self.with_runner(token), "invalid_scope", "invalid_json")


if __name__ == "__main__":
    unittest.main()
