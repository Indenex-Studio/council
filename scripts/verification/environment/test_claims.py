"""Exercise real fork boundaries, injected crashes and synthetic immutable snapshots."""
from dataclasses import replace
import json
import multiprocessing
import os
from pathlib import Path
import tempfile
import time
import unittest
from unittest.mock import patch

from benchmark import fixture
from benchmark_scratch import ScratchFixture
import claims
import preflight


FORK = multiprocessing.get_context("fork")


def _request(kind, ws, profile, scratch=None):
    spec = json.loads(profile.read_bytes())
    pins, _ = preflight.inventory(kind, ws)
    dependency, execution, _, _ = preflight.environment(kind, ws, pins, profile, scratch)
    scope = claims.Scope(spec["project"], spec["trust_domain"], spec["runner"], "host-1", execution)
    return (scope, kind, ws, profile), dependency


def _crash(session, request, after_write):
    original = session._write
    count = 0

    def interrupted(offset, data):
        nonlocal count
        original(offset, data)
        count += 1
        if count == after_write:
            os._exit(73)  # Simulate death while holding the kernel record lock.

    with patch.object(session, "_write", interrupted):
        session.prepare(*request, scratch_root=request[2].parent, lease_ms=150)


def _pause_owner(session, request, channel):
    original = session._finish

    def paused(lease, success):
        channel.send_bytes(str(lease.expires).encode())
        if not channel.poll(5) or channel.recv_bytes(1) != b"+":
            raise TimeoutError
        return original(lease, success)

    with channel, patch.object(session, "_finish", paused):
        result, inputs = session.prepare(*request, scratch_root=request[2].parent)
        channel.send_bytes(json.dumps([result, len(inputs)]).encode())


class ClaimTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.host = ScratchFixture(self.root)
        self.scratch = self.host.scratch_root
        self.request, self.dependency = _request("rust", *self.host.request("first"), self.scratch)
        self.scope, _, self.workspace, self.profile = self.request
        self.session = self.enterContext(claims.Session())

    def prepare(self, expected="prepared", *, request=None, reason=None, **options):
        report, inputs = self.session.prepare(*(request or self.request),
                                              scratch_root=self.scratch, **options)
        self.assertEqual(report["status"], expected, report)
        self.assertEqual(report.get("reason"), reason)
        self.assertEqual(len(inputs), 36 if expected == "prepared" else 0)
        self.assertNotIn(str(self.root), json.dumps(report))
        return inputs

    def child(self, target, *args):
        child = FORK.Process(target=target, args=(self.session, self.request, *args))
        child.start()

        def cleanup():
            if child.is_alive():
                child.kill()
                child.join(1)
            child.close()

        self.addCleanup(cleanup)
        return child

    def test_fresh_calls_are_cold_and_private(self):
        first, second = self.prepare(), self.prepare()
        self.assertTrue(all(type(b) is bytes and b == second[k] and b is not second[k]
                            for k, b in first.items()))
        with self.assertRaises(TypeError):
            first["more"] = b"no"
        self.assertFalse((self.workspace / "target").exists())
        state = os.pread(self.session._fd, 4096, 0)
        self.assertEqual(len(state), claims._SIZE)
        for value in (str(self.root), self.scope.project, self.scope.host, self.scope.execution_key):
            self.assertNotIn(value.encode(), state)
        self.assertNotIn(next(iter(first.values())), state)

    def test_npm_only_supplies_pinned_bytes(self):
        root = self.root / "npm"
        root.mkdir()
        request, _ = _request("npm", *fixture(root, "npm"))
        with patch("subprocess.Popen", side_effect=AssertionError("unexpected command")):
            report, inputs = self.session.prepare(*request)
        self.assertEqual(report, {"status": "prepared", "verified_bytes": 8192})
        self.assertEqual(len(inputs), 2)
        self.assertFalse((request[2] / "node_modules").exists())

    def test_scope_fields_and_host_authority(self):
        for field in ("project", "trust_domain", "runner", "host", "execution_key"):
            other = replace(self.scope, **{field: "a" * 64})
            self.assertNotEqual(other.digest(), self.scope.digest())
            if field != "host":
                reason = "execution_mismatch" if field == "execution_key" else "scope_mismatch"
                self.prepare("blocked", request=(other, *self.request[1:]), reason=reason)
        for invalid in (replace(self.scope, host=""), replace(self.scope, execution_key="bad"), None):
            self.prepare("blocked", request=(invalid, *self.request[1:]), reason="invalid_scope")
        self.prepare("blocked", request=(replace(self.scope, execution_key=self.dependency),
                                         *self.request[1:]), reason="execution_mismatch")

    def test_recheck_before_join_and_after_claim(self):
        spec = json.loads(self.profile.read_bytes())
        spec["policy_sha256"] = "a" * 64
        original = self.session._claim

        def substitute(*args):
            claim = original(*args)
            self.profile.write_text(json.dumps(spec))
            return claim

        with patch.object(self.session, "_claim", substitute):
            self.prepare("failed", reason="execution_mismatch")
        with patch.object(self.session, "_claim", side_effect=AssertionError("unexpected claim")):
            self.prepare("blocked", reason="execution_mismatch")
            Path(spec["tools"]["cargo"]["path"]).rename(self.root / "missing")
            self.prepare("blocked", reason="missing_tool")

    def test_no_replay_after_success_or_failure(self):
        self.prepare()
        sample = self.host.archives[-1]
        backup = self.root / "saved"
        sample.rename(backup)
        self.prepare("failed", reason="missing_archive")
        sample.write_bytes(b"bad")
        sample.chmod(0o444)
        self.prepare("failed", reason="corrupt_archive")
        backup.replace(sample)
        self.prepare()
        (self.workspace / "target").mkdir()
        self.prepare("blocked", reason="existing_output")

    def test_waiting_follower_never_prepares_or_receives_partial_inputs(self):
        for success in (True, False):
            if not success:
                self.host.archives[-1].rename(self.root / "missing")
            parent, child_end = FORK.Pipe()
            with self.subTest(success=success), parent, child_end:
                owner = self.child(_pause_owner, child_end)
                self.assertTrue(parent.poll(5))
                parent.recv_bytes(32)
                original = self.session._claim
                released = False

                def release_after_join(*args):
                    nonlocal released
                    claim = original(*args)
                    if not released:
                        self.assertIsNone(claim)
                        parent.send_bytes(b"+")
                        released = True
                    return claim

                with (patch.object(self.session, "_claim", release_after_join),
                      patch.object(preflight.Batch, "prepare", side_effect=AssertionError)):
                    self.prepare("suppressed" if success else "duplicate_failed")
                self.assertTrue(parent.poll(5))
                report, count = json.loads(parent.recv_bytes(256))
                self.assertEqual(report["status"], "prepared" if success else "failed")
                self.assertEqual(count, 36 if success else 0)
                owner.join(2)
                self.assertEqual(owner.exitcode, 0)

    def test_timeout_and_scope_isolation_then_fence_stopped_owner(self):
        parent, child_end = FORK.Pipe()
        with parent, child_end:
            owner = self.child(_pause_owner, child_end)
            self.assertTrue(parent.poll(5))
            expires = int(parent.recv_bytes(32))
            self.prepare("timeout", wait_ms=80)
            # Same dependency key alone does not suppress another execution.
            other, dependency = _request("rust", *self.host.request("next"), self.scratch)
            self.assertEqual(dependency, self.dependency)
            self.assertNotEqual(other[0].execution_key, self.scope.execution_key)
            self.prepare(request=other)
            host = replace(self.scope, host="host-2")
            self.prepare(request=(host, *self.request[1:]))
            # Advance only the replacing process. The original still thinks
            # it has time, so fencing must also check the committed generation.
            with patch.object(claims, "time") as clock:
                clock.monotonic_ns.return_value = expires
                self.prepare()
            parent.send_bytes(b"+")
            self.assertTrue(parent.poll(5))
            self.assertEqual(json.loads(parent.recv_bytes(256)), [{"status": "fenced"}, 0])
            owner.join(2)
            self.assertEqual(owner.exitcode, 0)

    def test_crash_releases_lock_and_recovers_staged_claim_active_and_staged_finish(self):
        # Exit after staging a claim, after publishing ownership, or after
        # staging completion. No torn state can count as a completed flight.
        for write in (1, 2, 3):
            with self.subTest(write=write):
                child = self.child(_crash, write)
                child.join(3)
                self.assertEqual(child.exitcode, 73)
                self.prepare(wait_ms=2000)

    def test_expiry_during_final_write_with_no_successor(self):
        original = self.session._write
        with patch.object(claims, "time") as clock:
            clock.monotonic_ns.return_value = 10

            def delayed(offset, data):
                if data == bytes([claims._DONE]):
                    clock.monotonic_ns.return_value += 1_000_000
                original(offset, data)

            with patch.object(self.session, "_write", delayed):
                self.prepare("fenced", lease_ms=1)
        self.prepare()

    def test_completed_wave_only_suppresses_its_own_overlapping_requests(self):
        key = self.scope.digest()
        start = time.monotonic_ns()
        deadline = start + 5_000_000_000
        first = self.session._claim(key, start, 1_000_000_000, deadline)
        self.assertTrue(self.session._finish(first, False))
        second_start = time.monotonic_ns()
        next_owner = self.session._claim(key, second_start, 1_000_000_000, deadline)
        self.assertFalse(self.session._finish(first, True))
        self.assertTrue(self.session._finish(next_owner, True))
        for arrived, outcome in ((start, "duplicate_failed"), (second_start, "suppressed")):
            self.assertEqual(self.session._claim(key, arrived, 1_000_000_000, deadline), outcome)

    def test_limits_and_closed_session(self):
        for name in ("wait_ms", "lease_ms"):
            for value in (0, -1, True, 1.5, claims.MAX_MS + 1):
                self.prepare("blocked", reason="invalid_duration", **{name: value})
        for _ in range(claims.MAX_ATTEMPTS):
            self.prepare()
        self.prepare("blocked", reason="attempt_limit")
        with claims.Session() as other:
            self.assertEqual(other.prepare(*self.request, scratch_root=self.scratch)[0]["status"],
                             "prepared")
        report, inputs = other.prepare(*self.request, scratch_root=self.scratch)
        self.assertEqual(report, {"status": "blocked", "reason": "closed_session"})
        self.assertFalse(inputs)


if __name__ == "__main__":
    unittest.main()
