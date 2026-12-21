"""Preflight must enforce byte limits before consuming oversized inputs."""
from collections import Counter
from contextlib import contextmanager
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from benchmark import fixture, sha256
from benchmark_scratch import ScratchFixture
import preflight
from test_nested import repin


class PreflightBudgetTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.batch = preflight.Batch()

    def prepare(self, kind, workspace, profile, reason=None):
        # Observe the real sequential streams even when a size check raises Blocked.
        opened = preflight.opened
        consumed = Counter()

        @contextmanager
        def observed(path, role):
            with opened(path, role) as (stream, info):
                try:
                    yield stream, info
                finally:
                    consumed[role] += stream.tell()

        with patch.object(preflight, "opened", observed):
            report = self.batch.prepare(kind, workspace, profile)
        self.assertEqual(report.get("reason"), reason, report)
        self.assertIs(report["eligible"], reason is None, report)
        self.assertEqual(len(self.batch.inputs), 0 if reason else report["unique"])
        return report, consumed

    def test_oversized_manifest_and_lock_block_before_read(self):
        limit = 2 * 1024 * 1024
        for kind in ("rust", "npm"):
            for role, name in zip(("manifest", "lock"), preflight.FILES[kind]):
                with self.subTest(kind=kind, role=role):
                    root = self.root / name
                    root.mkdir()
                    workspace, profile = fixture(root, kind)
                    path = workspace / name
                    # Trailing spaces preserve valid TOML and JSON at the exact limit.
                    pinned = path.read_bytes().ljust(limit)
                    path.write_bytes(pinned)
                    repin(profile, **{role + "_sha256": sha256(pinned)})
                    cold, reads = self.prepare(kind, workspace, profile)
                    self.assertEqual(reads[role], limit)

                    with path.open("ab") as stream:
                        stream.write(b" ")
                    blocked, reads = self.prepare(kind, workspace, profile, "invalid_" + role)
                    self.assertEqual(reads[role], 0)
                    self.assertEqual(reads["archive"], 0)
                    self.assertEqual((blocked["verified_bytes"], blocked["reused_bytes"]), (0, 0))

                    path.write_bytes(pinned)
                    restored, _ = self.prepare(kind, workspace, profile)
                    self.assertEqual(restored, cold)

    def test_unique_archive_budget_includes_reused_bytes(self):
        request = fixture(self.root, "npm")
        # Three references share two 4096-byte payloads. Scale only the total limit.
        with patch.object(preflight, "MAX_TOTAL", 8192):
            cold, reads = self.prepare("npm", *request)
            self.assertEqual((cold["references"], cold["unique"]), (3, 2))
            self.assertEqual(cold["verified_bytes"], 8192)
            self.assertEqual(reads["archive"], 8192)

        with patch.object(preflight, "MAX_TOTAL", 8191):
            warm, reads = self.prepare("npm", *request, reason="batch_too_large")
            self.assertEqual(warm["counts"], {"reused": 1, "batch_too_large": 1})
            self.assertEqual((warm["verified_bytes"], warm["reused_bytes"]), (0, 4096))
            self.assertEqual(reads["archive"], 0)

            # The rejected warm request must have dropped the entire pool.
            retry, reads = self.prepare("npm", *request, reason="batch_too_large")
            self.assertEqual(retry["counts"], {"verified": 1, "batch_too_large": 1})
            self.assertEqual((retry["verified_bytes"], retry["reused_bytes"]), (4096, 0))
            self.assertEqual(reads["archive"], 4096)

        restored, _ = self.prepare("npm", *request)
        self.assertEqual(restored, cold)

    def test_failed_digest_still_consumes_archive_budget(self):
        size = 128
        host = ScratchFixture(self.root, size)
        self.batch = preflight.Batch(scratch_root=host.scratch_root)
        request = host.request("corrupt")
        first = host.archives[0]
        first.chmod(0o644)
        first.write_bytes(b"!" * size)
        first.chmod(0o444)

        with patch.object(preflight, "MAX_TOTAL", 3 * size):
            report, reads = self.prepare("rust", *request, reason="corrupt_archive")
        self.assertEqual(reads["archive"], 3 * size)
        self.assertEqual((report["verified_bytes"], report["reused_bytes"]), (2 * size, 0))
        self.assertEqual(report["counts"], {"corrupt_archive": 1, "verified": 2,
                                            "batch_too_large": len(host.archives) - 3})


if __name__ == "__main__":
    unittest.main()
