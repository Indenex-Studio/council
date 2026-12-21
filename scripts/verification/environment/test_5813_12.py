"""A failed archive check must reach every already-waiting claim follower."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import benchmark_claims
from benchmark_scratch import ScratchFixture
import claims
import preflight
from test_claims import FORK, _request


class ClaimFailureTests(unittest.TestCase):
    def test_unsafe_archive_fails_both_waiting_followers(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        host = ScratchFixture(root, size=benchmark_claims.SIZE)
        workspace, profile = host.request("unsafe-archive")
        request, _ = _request("rust", workspace, profile, host.scratch_root)
        _, refs = preflight.inventory("rust", workspace)

        # Even byte-for-byte correct content is unsafe through a symlink.
        archive = host.archives[-1]
        saved = archive.rename(root / "saved")
        archive.symlink_to(saved)

        # The cohort synchronizes arrivals. Hold publication until two distinct
        # followers have actually seen the active claim and released its lock.
        waiting = FORK.Barrier(3, timeout=2)
        joined = False  # Each fork has its own copy, even across repeated polls.
        claim = claims.Session._claim
        finish = claims.Session._finish

        def observe_wait(session, *args):
            nonlocal joined
            result = claim(session, *args)
            if result is None and not joined:
                joined = True
                waiting.wait()
            return result

        def publish_failure(session, lease, success):
            self.assertFalse(success)
            waiting.wait()
            return finish(session, lease, success)

        with (patch.object(claims.Session, "_claim", observe_wait),
              patch.object(claims.Session, "_finish", publish_failure)):
            result = benchmark_claims._cohort(
                (request[0], workspace, profile, {ref.key for ref in refs}),
                shared=True, failure="unsafe_archive")

        self.assertEqual(result["roles"], {"failed": 1, "duplicate_failed": 2})
        self.assertEqual(result["attempts"], 1)
        self.assertEqual(result["verified_bytes"], 35 * benchmark_claims.SIZE)
        self.assertEqual(result["prepared_bytes"], 0)


if __name__ == "__main__":
    unittest.main()
