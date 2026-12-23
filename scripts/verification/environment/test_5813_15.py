"""Exercise the scratch benchmark's own teardown across independent offline runs."""
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

import benchmark
import benchmark_scratch


class ScratchBenchmarkTests(unittest.TestCase):
    def run_benchmark(self, output):
        # Keep a reference so garbage collection cannot hide a missed context exit.
        directory = tempfile.TemporaryDirectory(dir="/dev/shm")
        self.addCleanup(directory.cleanup)
        with patch.object(tempfile, "TemporaryDirectory", return_value=directory), \
                redirect_stdout(output):
            try:
                runpy.run_path(benchmark_scratch.__file__, run_name="__main__")
            finally:
                self.assertFalse(Path(directory.name).exists())
        self.assertNotIn(directory.name, output.getvalue())

    def stable_report(self):
        output = StringIO()
        self.run_benchmark(output)
        report = json.loads(output.getvalue())
        self.assertEqual(set(report.pop("median_ms")), {"cold", "warm"})
        for probe in report["blocked"].values():
            probe.pop("ms")
        return report

    def test_reuse_and_blocked_probes_repeat_after_teardown(self):
        first = self.stable_report()
        self.assertEqual(self.stable_report(), first)
        self.assertEqual(first, {
            "fixture": "synthetic_rust", "pairs": 5, "unique": 36,
            "same_dependency_key": True, "distinct_execution_keys": True,
            "cold_verified_bytes": 36 * 128 * 1024,
            "warm_reused_bytes": 36 * 128 * 1024, "warm_verified_bytes": 0,
            "blocked": {
                "corrupt_archive": {"counts": {"corrupt_archive": 1, "reused": 35}},
                "missing_archive": {"counts": {"missing_archive": 13, "verified": 23}},
            },
        })

    def test_missing_tool_aborts_without_report_and_cleans_up(self):
        fixture = benchmark.fixture

        def without_cargo(root, kind, size):
            workspace, profile = fixture(root, kind, size)
            (root / "tools" / "cargo").rename(root / "missing")
            return workspace, profile

        output = StringIO()
        with patch.object(benchmark, "fixture", without_cargo):
            with self.assertRaisesRegex(RuntimeError, "^missing_tool$"):
                self.run_benchmark(output)
        self.assertEqual(output.getvalue(), "")


if __name__ == "__main__":
    unittest.main()
