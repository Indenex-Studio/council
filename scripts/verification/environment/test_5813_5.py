"""Scratch reservations across overlapping offline preparations (Hearthwood #5813)."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from benchmark_scratch import ScratchFixture
import claims
import preflight
from test_claims import FORK, _pause_owner, _request


class ScratchOverlapTests(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        host = ScratchFixture(root)
        self.scratch = host.scratch_root
        workspace, profile = host.request("first")
        self.first, _ = _request("rust", workspace, profile, self.scratch)
        second = root / "second.json"
        second.write_text(json.dumps(dict(json.loads(profile.read_bytes()), run_id="second")))
        self.same_path, _ = _request("rust", workspace, second, self.scratch)
        self.same_run, _ = _request("rust", *host.request("first"), self.scratch)
        self.fresh, _ = _request("rust", *host.request("third"), self.scratch)
        self.session = self.enterContext(claims.Session())

    def prepare(self, request):
        return self.session.prepare(*request, scratch_root=self.scratch)

    def test_active_owner_excludes_conflicts_only(self):
        parent, child = FORK.Pipe()
        with parent, child:
            owner = FORK.Process(target=_pause_owner, args=(self.session, self.first, child))
            owner.start()
            try:
                self.assertTrue(parent.poll(5))
                parent.recv_bytes(32)  # Owner has verified everything but cannot publish yet.
                for request, reason in ((self.same_path, "repeated_workspace"),
                                        (self.same_run, "repeated_run")):
                    with self.subTest(reason=reason), patch.object(
                            preflight.Batch, "prepare", side_effect=AssertionError):
                        report, inputs = self.prepare(request)
                        self.assertEqual(report, {"status": "blocked", "reason": reason})
                        self.assertFalse(inputs)
                report, inputs = self.prepare(self.fresh)
                self.assertEqual((report["status"], len(inputs)), ("prepared", 36))
            finally:
                parent.send_bytes(b"+")
                owner.join(5)
                if owner.is_alive():
                    owner.kill()
                    owner.join()
            self.assertEqual(owner.exitcode, 0)
            self.assertTrue(parent.poll(5))
            report, count = json.loads(parent.recv_bytes(256))
            self.assertEqual((report["status"], count), ("prepared", 36))
        report, inputs = self.prepare(self.same_path)
        self.assertEqual((report["status"], len(inputs)), ("prepared", 36))

    def test_owner_finished_during_contender_validation(self):
        validate = claims._validate

        def delayed(*args):
            with patch.object(claims, "_validate", validate):
                report, inputs = self.prepare(self.first)
                self.assertEqual((report["status"], len(inputs)), ("prepared", 36))
            return validate(*args)

        with patch.object(claims, "_validate", delayed):
            report, inputs = self.prepare(self.same_path)
        self.assertEqual(report, {"status": "blocked", "reason": "repeated_workspace"})
        self.assertFalse(inputs)
