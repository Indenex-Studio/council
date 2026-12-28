"""The host dialog only reads the launcher's private report for this failure."""

import importlib.util
import json
import os
import tempfile
import threading
import unittest
from pathlib import Path
from unittest import mock


spec = importlib.util.spec_from_file_location(
    "startup_dialog", Path(__file__).resolve().parents[1] / "council-startup-dialog.py"
)
dialog = importlib.util.module_from_spec(spec)
spec.loader.exec_module(dialog)

NAME = "startup-20261227T121400-123456-1234.log"
REASON = "storage_mount_failure"


def event(stage, **fields):
    entry = dict(time="2026-12-27T12:14:00.123+00:00", elapsed_ms=123, stage=stage, **fields)
    return (json.dumps(entry) + "\n").encode()


REPORT = (
    event("begin", attempt=1)
    + event("start_failed", attempt=1, reason=REASON, exit_code=125)
    + event("result", result="failed", reason=REASON, attempt=1)
)


class StartupReport(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name).resolve()
        self.state = self.home / "private state"
        self.folder = self.state / "council/startup"
        self.folder.mkdir(mode=0o700, parents=True)
        self.path = self.folder / NAME
        self.path.write_bytes(REPORT)
        self.path.chmod(0o600)
        env = mock.patch.dict(os.environ, HOME=str(self.home), XDG_STATE_HOME=str(self.state), XDG_RUNTIME_DIR="")
        env.start()
        self.addCleanup(env.stop)

    def read(self, path=None, reason=REASON):
        return dialog.read_report(str(path or self.path), reason)

    def test_private_report_and_default_state_location(self):
        self.assertTrue(self.read())
        default = self.home / ".local/state"
        default.parent.mkdir()
        self.state.rename(default)
        path = default / "council/startup" / NAME
        del os.environ["XDG_STATE_HOME"]
        self.assertTrue(self.read(path))
        os.environ["XDG_STATE_HOME"] = "relative"
        self.assertTrue(self.read(path))

    def test_only_the_latest_failed_attempt_matches(self):
        latest = "container_init_timeout"
        self.assertIsNone(self.read(reason=latest))
        retry = REPORT + event("dialog", exit_code=10) + event("begin", attempt=2)
        self.path.write_bytes(retry)
        self.assertIsNone(self.read())
        self.path.write_bytes(retry + event("result", result="failed", reason=latest, attempt=2))
        self.assertTrue(self.read(reason=latest))
        self.assertIsNone(self.read())
        self.path.write_bytes(retry + event("result", result="opened", attempt=2))
        self.assertIsNone(self.read())

    def test_timeout_reports_only_verified_last_state(self):
        reason = "container_init_timeout"
        self.path.write_bytes(event("begin", attempt=2) + event("container", state="running")
                              + event("result", attempt=2, reason=reason, result="failed"))
        rows = dict(self.read(reason=reason))
        self.assertEqual(rows["Container"], "Running at last check")
        self.assertNotIn("journal", str(rows))
        self.assertNotIn("container_setup_done", str(rows))

    def test_numbers_are_checked_and_no_start_error_is_inferred_from_125(self):
        self.path.write_bytes(REPORT.replace(b"125", b'"private"'))
        self.assertNotIn("private", str(self.read()))
        other = "container_start_failed"
        self.path.write_bytes(REPORT.replace(REASON.encode(), other.encode()))
        self.assertNotIn("ENOENT", str(self.read(reason=other)))
        self.path.write_bytes(REPORT.replace(b'"attempt": 1', b'"attempt": true'))
        self.assertIsNone(self.read())

    def test_only_launcher_names_in_the_exact_directory(self):
        self.assertIsNone(self.read(self.path.name))
        self.assertIsNone(self.read(self.folder / ".." / "startup" / NAME))
        other = self.path.rename(self.folder / "other.log")
        self.assertIsNone(self.read(other))
        self.assertIsNone(self.read())
        outside = other.rename(self.home / NAME)
        self.assertIsNone(self.read(outside))
        self.assertIsNone(self.read(self.folder / "../../.." / NAME))

    def test_leaf_symlink_and_hard_link(self):
        other = self.path.rename(self.home / NAME)
        self.path.symlink_to(other)
        self.assertIsNone(self.read())
        self.path.unlink()
        os.link(other, self.path)
        self.assertIsNone(self.read())

    def test_symlink_above_startup_directory(self):
        council = self.folder.parent
        moved = council.rename(self.home / "elsewhere")
        council.symlink_to(moved, target_is_directory=True)
        self.assertIsNone(self.read())

    def test_private_file_and_directory_owned_by_this_user(self):
        for target, mode in ((self.path, 0o600), (self.folder, 0o700)):
            target.chmod(mode | 0o040)
            self.assertIsNone(self.read())
            target.chmod(mode)
        with mock.patch.object(os, "getuid", return_value=os.getuid() + 1):
            self.assertIsNone(self.read())

    def test_fifo_is_not_a_report(self):
        self.path.unlink()
        os.mkfifo(self.path, 0o600)
        # A regression that waits for the writer must not hang the whole proof.
        replies = []
        reader = threading.Thread(target=lambda: replies.append(self.read()), daemon=True)
        reader.start()
        reader.join(2)
        self.assertEqual(replies, [None])

    def test_oversized_even_with_valid_rows(self):
        self.path.write_bytes(event("inspect", exit_code=0) * 3200 + REPORT)
        self.assertGreater(self.path.stat().st_size, 260 * 1024)
        self.assertIsNone(self.read())

    def test_malformed_data_and_partial_writes(self):
        for data in (b"", b"\xff\n", b"[]\n", b"null\n", b"not JSON\n", REPORT + b'{"stage":'):
            with self.subTest(data=data):
                self.path.write_bytes(data)
                self.assertIsNone(self.read())
