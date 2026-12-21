"""Independent scratch executions can progress while a duplicate waits for its owner."""
import json
from pathlib import Path
import tempfile
import time
import unittest
from unittest.mock import patch

from benchmark_scratch import ScratchFixture
import claims
from test_claims import FORK, _pause_owner, _request


def _follow(session, request, start, waiting, channel):
    original = session._claim

    def observe(*args):
        claim = original(*args)
        if claim is None:
            waiting.set()
        return claim

    with channel, patch.object(session, "_claim", observe):
        if not start.wait(5):
            raise TimeoutError
        report, inputs = session.prepare(*request, scratch_root=request[2].parent, wait_ms=4000)
        channel.send_bytes(json.dumps([report, len(inputs)]).encode())


class ConcurrentScopeTests(unittest.TestCase):
    def child(self, target, *args):
        parent, child_end = FORK.Pipe()
        self.enterContext(parent)
        with child_end:
            child = FORK.Process(target=target, args=(*args, child_end))
            child.start()

        def cleanup():
            if child.is_alive():
                child.kill()
                child.join(1)
            child.close()

        self.addCleanup(cleanup)
        return child, parent

    def test_sibling_progress_and_bounded_wait_under_contention(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        host = ScratchFixture(root, size=1024)
        scratch = host.scratch_root
        first, dependency = _request("rust", *host.request("first"), scratch)
        sibling, other_dependency = _request("rust", *host.request("sibling"), scratch)
        self.assertEqual(dependency, other_dependency)
        self.assertNotEqual(first[0].execution_key, sibling[0].execution_key)

        # Fork both children before any request. Hold the first owner at publication.
        session = self.enterContext(claims.Session())
        start, waiting = FORK.Event(), FORK.Event()
        follower, follow_pipe = self.child(_follow, session, first, start, waiting)
        owner, owner_pipe = self.child(_pause_owner, session, first)
        self.assertTrue(owner_pipe.poll(5))
        expires = int(owner_pipe.recv_bytes(32))
        start.set()
        self.assertTrue(waiting.wait(2), "duplicate never observed the active claim")

        prepared = {"status": "prepared", "verified_bytes": 36 * 1024}
        report, inputs = session.prepare(*sibling, scratch_root=scratch, wait_ms=1000)
        self.assertEqual(report, prepared)
        self.assertCountEqual(inputs.values(), (path.read_bytes() for path in host.archives))

        # A shorter wait must expire empty without disturbing the owner or its follower.
        wait_ms = 100
        began = time.monotonic_ns()
        report, inputs = session.prepare(*first, scratch_root=scratch, wait_ms=wait_ms)
        elapsed_ms = (time.monotonic_ns() - began) / 1_000_000
        self.assertEqual((report, inputs), ({"status": "timeout"}, {}))
        self.assertGreaterEqual(elapsed_ms, wait_ms)
        self.assertLess(elapsed_ms, 2000)  # Allow scheduling delay well inside the owner's lease.

        # Require another real poll after both the sibling completion and the timeout.
        waiting.clear()
        self.assertTrue(waiting.wait(2), "follower stopped waiting before its owner published")
        self.assertLess(time.monotonic_ns(), expires)
        owner_pipe.send_bytes(b"+")
        for child, pipe, expected in ((owner, owner_pipe, [prepared, 36]),
                                      (follower, follow_pipe, [{"status": "suppressed"}, 0])):
            child.join(2)
            self.assertEqual(child.exitcode, 0)
            self.assertEqual(json.loads(pipe.recv_bytes(256)), expected)


if __name__ == "__main__":
    unittest.main()
