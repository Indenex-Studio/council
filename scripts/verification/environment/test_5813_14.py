"""Check archive hashing work directly. benchmark.py reports wall time only."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import benchmark
import preflight


class BenchmarkAccountingTests(unittest.TestCase):
    def test_archive_work_across_cold_warm_and_blocked_requests(self):
        for kind in ("rust", "npm"):
            with self.subTest(kind=kind), tempfile.TemporaryDirectory(dir="/dev/shm") as directory:
                self.check_accounting(Path(directory), kind)

    def check_accounting(self, root, kind):
        size = 37
        workspace, profile = benchmark.fixture(root, kind, size=size)
        _, refs = preflight.inventory(kind, workspace)
        # npm references the same beta archive twice.
        self.assertEqual(refs.total(), 3 if kind == "npm" else 2)
        first, second = (root / "archives" / archive.relative for archive in refs)
        a, b = first.read_bytes(), second.read_bytes()
        batch = preflight.Batch()

        def check(hashed, *, verified, reused, reason=None):
            # Observe real digest inputs, including work that fails verification.
            with patch.object(preflight.hashlib, "new", wraps=preflight.hashlib.new) as digest:
                report = batch.prepare(kind, workspace, profile)
            self.assertCountEqual([call.args[1] for call in digest.call_args_list], hashed)
            self.assertEqual(report["verified_bytes"], verified)
            self.assertEqual(report["reused_bytes"], reused)
            self.assertEqual(report.get("reason"), reason)
            self.assertEqual(report["eligible"], reason is None)
            if reason:
                self.assertFalse(batch.inputs)
            else:
                self.assertCountEqual(batch.inputs.values(), [a, b])

        check([a, b], verified=2 * size, reused=0)
        check([], verified=0, reused=2 * size)

        # A new file identity requires a fresh digest even for identical bytes.
        original = first.rename(root / "original")
        first.write_bytes(a)
        first.chmod(0o444)
        check([a], verified=size, reused=size)

        first.rename(root / "replacement")
        corrupt = b"!" * size
        first.write_bytes(corrupt)
        first.chmod(0o444)
        check([corrupt], verified=0, reused=size, reason="corrupt_archive")

        # A blocked pass accounts for its good sibling but cannot keep it warm.
        first.rename(root / "corrupt")
        check([b], verified=size, reused=0, reason="missing_archive")
        original.rename(first)
        check([a, b], verified=2 * size, reused=0)


if __name__ == "__main__":
    unittest.main()
