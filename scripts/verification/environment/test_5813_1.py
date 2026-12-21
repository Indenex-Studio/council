"""Cargo registry identities must be unique before archive reuse."""
from pathlib import Path
import tempfile
import tomllib
import unittest

from benchmark import fixture, sha256
import preflight
from test_scratch import change


class CargoLockIdentityTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.workspace, self.profile = fixture(root, "rust")
        self.manifest = (self.workspace / "Cargo.toml").read_bytes()
        self.lock = self.workspace / "Cargo.lock"
        self.original = self.lock.read_bytes()
        self.prefix, self.alpha, self.beta = self.original.decode().rsplit("[[package]]", 2)
        checksum = tomllib.loads(self.alpha)["checksum"]
        self.conflict = self.alpha.replace(checksum, sha256(b"other alpha archive"))

    def lock_with(self, first, last):
        # Separate the two alpha records with a valid, unrelated crate.
        return "[[package]]".join((self.prefix, first, self.beta, last)).encode()

    def test_same_name_with_distinct_versions_is_allowed(self):
        newer = self.conflict.replace('version = "1.0.0"', 'version = "2.0.0"')
        crates = preflight.crates(self.manifest, self.lock_with(self.alpha, newer))
        self.assertCountEqual([crate.relative for crate in crates],
                              ["alpha-1.0.0.crate", "beta-1.0.0.crate", "alpha-2.0.0.crate"])

    def assert_duplicate_blocked(self, first, last):
        duplicate = self.lock_with(first, last)
        with self.assertRaisesRegex(preflight.Blocked, "^duplicate_package$"):
            list(preflight.crates(self.manifest, duplicate))

        batch = preflight.Batch()
        cold = batch.prepare("rust", self.workspace, self.profile)
        self.assertTrue(cold["eligible"], cold)
        self.assertEqual(cold["counts"], {"verified": 2})
        warm = batch.prepare("rust", self.workspace, self.profile)
        self.assertEqual(warm["counts"], {"reused": 2})
        self.assertEqual(len(batch.inputs), 2)

        # Pin the changed bytes so a stale profile cannot explain the rejection.
        self.lock.write_bytes(duplicate)
        change(self.profile, lock_sha256=sha256(duplicate))
        blocked = batch.prepare("rust", self.workspace, self.profile)
        self.assertFalse(blocked["eligible"], blocked)
        self.assertEqual(blocked["reason"], "duplicate_package")
        self.assertEqual(blocked["verified_bytes"], 0)
        self.assertEqual(blocked["reused_bytes"], 0)
        self.assertFalse(batch.inputs)

        self.lock.write_bytes(self.original)
        change(self.profile, lock_sha256=sha256(self.original))
        self.assertEqual(batch.prepare("rust", self.workspace, self.profile), cold)

    def test_identical_duplicate_clears_warm_batch(self):
        self.assert_duplicate_blocked(self.alpha, self.alpha)

    def test_conflicting_checksum_first(self):
        self.assert_duplicate_blocked(self.conflict, self.alpha)

    def test_conflicting_checksum_last(self):
        self.assert_duplicate_blocked(self.alpha, self.conflict)


if __name__ == "__main__":
    unittest.main()
