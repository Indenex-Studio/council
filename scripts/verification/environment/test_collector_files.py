"""Deterministic file races and read limits. No system tool paths are probed."""
from dataclasses import replace
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import collector
from suitability import assess
from test_suitability import requirements


class FileTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.directory = self.root / "bin"
        self.directory.mkdir(mode=0o700)
        fd = os.open(self.directory, os.O_DIRECTORY | os.O_PATH)
        self.addCleanup(os.close, fd)
        pins = {}
        for name in ("node", "npm"):
            path = self.directory / name
            data = name.encode().ljust(32, b".")
            path.write_bytes(data)
            path.chmod(0o555)
            pins[name] = collector.ToolPin(path, fd, hashlib.sha256(data).hexdigest())
        self.node = pins["node"].path
        self.scope = collector.Scope("npm", "council", "first", "fixture",
                                     "x86_64-unknown-linux-gnu", "c" * 64, "request-1")
        self.approval = collector.Approval(self.scope, 90, 120, pins)

    def report(self, clock=lambda: 100):
        return json.loads(collector.collect(self.scope, approval=self.approval, clock=clock))

    def test_invalid_paths_denied_before_any_observation(self):
        pin = self.approval.tools["npm"]
        for path in (Path("npm"), Path("/npm"), self.directory / "arbitrary",
                     self.directory / ".." / "npm", self.root / ".hidden" / "npm",
                     collector.ROOT / "bin" / "npm", self.root / ("sub/" * 32) / "npm"):
            with self.subTest(path=path), patch("os.open") as opened, patch("os.fstat") as metadata:
                self.approval.tools["npm"] = replace(pin, path=path)
                self.assertEqual(self.report(), {"status": "unknown", "reason": "not_approved"})
                opened.assert_not_called()
                metadata.assert_not_called()

    def test_missing_redirected_or_replaced_parent_is_not_absence(self):
        moved = self.directory.rename(self.root / "moved")
        with patch("os.read") as read:
            self.assertEqual(self.report()["tools"]["node"], {"state": "unknown"})
            self.directory.symlink_to(moved, target_is_directory=True)
            self.assertEqual(self.report()["tools"]["node"], {"state": "unknown"})
            self.directory.unlink()
            self.directory.mkdir(mode=0o700)
            self.assertEqual(self.report()["tools"]["node"], {"state": "changed"})
            read.assert_not_called()

    def during_read(self, number, action):
        read = os.read
        calls = 0

        def intercept(fd, size):
            nonlocal calls
            data = read(fd, size)
            calls += 1
            if calls == number:
                action()
            return data

        with patch("os.read", side_effect=intercept):
            report = self.report()
        self.assertGreaterEqual(calls, number)
        return report

    def test_rename_over_open_file_even_with_identical_bytes(self):
        other = self.root / "replacement"
        other.write_bytes(self.node.read_bytes())
        other.chmod(0o555)
        report = self.during_read(1, lambda: other.replace(self.node))
        self.assertEqual(report["tools"]["node"], {"state": "changed"})

    def test_same_size_in_place_edit_while_reading_another_tool(self):
        stamp = self.node.stat().st_mtime_ns

        def edit():
            self.node.chmod(0o755)
            self.node.write_bytes(b"x" * 32)
            self.node.chmod(0o555)
            os.utime(self.node, ns=(stamp, stamp))

        report = self.during_read(2, edit)
        self.assertEqual(report["tools"]["node"], {"state": "changed"})

    def test_missing_tool_appears_before_completion(self):
        moved = self.node.rename(self.root / "moved")
        report = self.during_read(1, lambda: moved.rename(self.node))
        self.assertEqual(report["tools"]["node"], {"state": "changed"})

    def test_read_budget_and_no_directory_scan(self):
        with patch.object(collector, "MAX_TOOL", 31), patch("os.read") as read:
            self.assertEqual(self.report()["tools"], {k: {"state": "unknown"} for k in ("node", "npm")})
            read.assert_not_called()
        # A failed digest check still consumes the aggregate read allowance.
        pin = self.approval.tools["node"]
        self.approval.tools["node"] = replace(pin, sha256="f" * 64)
        with patch.object(collector, "MAX_TOTAL", 63), patch("os.read", wraps=os.read) as read, \
                patch("os.listdir") as listing, patch("os.scandir") as scanning:
            result = self.report()
            self.assertEqual(result["tools"], {"node": {"state": "changed"}, "npm": {"state": "unknown"}})
            self.assertEqual(read.call_count, 1)
            self.assertEqual(read.call_args.args[1], 32)
            listing.assert_not_called()
            scanning.assert_not_called()

    def test_deadline_revocation_and_unusable_clocks_discard_results(self):
        with patch.object(collector, "MAX_SECONDS", 0), patch("os.open") as opened:
            self.assertEqual(self.report(), {"status": "unknown", "reason": "timeout"})
            opened.assert_not_called()
        denied = {"status": "unknown", "reason": "not_current"}
        for bad in (None, True, float("nan"), float("inf")):
            with patch("os.open") as opened:
                self.assertEqual(self.report(lambda: bad), denied)
                opened.assert_not_called()
        self.assertEqual(self.report(iter((100, 99)).__next__), denied)
        self.assertEqual(self.during_read(1, self.approval.tools.clear), denied)

    def test_partial_observations_are_never_a_suitability_inventory(self):
        raw = collector.collect(self.scope, approval=self.approval, clock=lambda: 100)
        result = assess(requirements("npm"), raw, authenticate=lambda data: data == raw,
                        now=101, max_age=10)
        self.assertEqual(result, {"status": "unknown", "reason": "invalid_inventory"})


if __name__ == "__main__":
    unittest.main()
