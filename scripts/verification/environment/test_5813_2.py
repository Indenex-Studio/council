"""Offline npm lock regressions for integrity encodings and package aliases."""
import base64
import json
from pathlib import Path
import tempfile
import unittest

from benchmark import fixture, sha256
import preflight


class NpmTarballTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.workspace, self.profile = fixture(root, "npm")
        self.manifest, self.lock = (self.workspace / name for name in preflight.FILES["npm"])
        self.doc = json.loads(self.lock.read_bytes())
        self.packages = self.doc["packages"]
        self.nested = self.packages["node_modules/alpha/node_modules/beta"]

    def test_every_reference_needs_one_canonical_sha512(self):
        manifest = self.manifest.read_bytes()
        sri = self.nested["integrity"]
        sha256_sri = "sha256-" + base64.b64encode(bytes(32)).decode()
        for variant, value in (
            ("missing", None),
            ("array", [sri]),
            ("legacy sha1", "sha1-" + base64.b64encode(bytes(20)).decode()),
            ("sha256", sha256_sri),
            ("wrong prefix", sri.replace("sha512-", "SHA512-")),
            ("multiple digests", f"{sri} {sha256_sri}"),
            ("trailing whitespace", sri + "\n"),
            ("unpadded", sri.rstrip("=")),
            ("invalid alphabet", "sha512-_" + sri[8:]),
        ):
            with self.subTest(variant=variant):
                if value is None:
                    del self.nested["integrity"]
                else:
                    self.nested["integrity"] = value
                # The top-level beta has already supplied a valid reference.
                with self.assertRaisesRegex(preflight.Blocked, "^invalid_checksum$"):
                    list(preflight.tarballs(manifest, json.dumps(self.doc).encode()))

    def test_escaped_location_cannot_override_a_pin(self):
        # The JSON keys decode to the same path, with different valid digests.
        beta = self.packages["node_modules/beta"]
        shadow = {**beta, "integrity": self.packages["node_modules/alpha"]["integrity"]}
        key = '"node_modules/beta"'
        duplicate = r'"node_modules/\u0062eta": ' + json.dumps(shadow)
        lock = json.dumps(self.doc).replace(key, f"{duplicate}, {key}")
        with self.assertRaisesRegex(preflight.Blocked, "^duplicate_key$"):
            list(preflight.tarballs(self.manifest.read_bytes(), lock.encode()))

    def assert_batch_blocked(self, reason):
        batch = preflight.Batch()
        original = self.lock.read_bytes()
        profile = json.loads(self.profile.read_bytes())

        def prepare(lock):
            # Keep the profile pin valid so a stale lock hash cannot cause the rejection.
            self.lock.write_bytes(lock)
            self.profile.write_text(json.dumps({**profile, "lock_sha256": sha256(lock)}))
            return batch.prepare("npm", self.workspace, self.profile)

        cold = prepare(original)
        self.assertTrue(cold["eligible"], cold)
        self.assertEqual(len(batch.inputs), 2)
        blocked = prepare(json.dumps(self.doc).encode())
        self.assertFalse(blocked["eligible"], blocked)
        self.assertEqual(blocked["reason"], reason)
        self.assertEqual((blocked["verified_bytes"], blocked["reused_bytes"]), (0, 0))
        self.assertFalse(batch.inputs)
        self.assertEqual(prepare(original), cold)

    def test_nonzero_pad_bits_cannot_alias_a_verified_digest(self):
        sri = self.nested["integrity"]
        # With two padding characters the last sextet is A, Q, g or w.
        # Incrementing it changes only an unused bit, even under strict decoding.
        alias = sri[:-3] + chr(ord(sri[-3]) + 1) + "=="
        self.assertEqual(base64.b64decode(alias[7:], validate=True),
                         base64.b64decode(sri[7:], validate=True))
        self.nested["integrity"] = alias
        self.assert_batch_blocked("invalid_checksum")

    def test_scoped_alias_cannot_borrow_an_unscoped_tarball(self):
        # The basename, version, registry URL and digest all match the real beta.
        self.packages["node_modules/alpha"]["dependencies"] = {"@other/beta": "npm:beta@1.0.0"}
        self.packages["node_modules/alpha/node_modules/@other/beta"] = {
            **self.nested, "name": "beta",
        }
        self.assert_batch_blocked("unsupported_source")


if __name__ == "__main__":
    unittest.main()
