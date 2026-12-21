"""Private RAM fixtures for the opt-in, read-only device tool collector."""
from dataclasses import asdict, replace
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from collector import Approval, Scope, ToolPin, collect
from suitability import TOOL_NAMES


class CollectorTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        fd = os.open(self.root, os.O_RDONLY | os.O_DIRECTORY)
        self.addCleanup(os.close, fd)
        self.pins = {}
        for name in sorted(set().union(*TOOL_NAMES.values())):
            path = self.root / name
            data = f"private fixture bytes for {name}".encode()
            path.write_bytes(data)
            path.chmod(0o555)
            self.pins[name] = ToolPin(path, fd, hashlib.sha256(data).hexdigest())
        self.scope = Scope("rust", "private-project", "private-runner", "private-domain",
                           "x86_64-unknown-linux-gnu", "a" * 64, "private-request")
        self.grant = self.approval(self.scope)

    def approval(self, scope):
        return Approval(scope, 90, 120, {k: self.pins[k] for k in TOOL_NAMES[scope.kind]})

    def observe(self, scope, **kwargs):
        kwargs.setdefault("clock", lambda: 100)
        raw = collect(scope, **kwargs)
        self.assertIs(type(raw), bytes)
        result = json.loads(raw)
        self.assertEqual(raw, json.dumps(result, sort_keys=True, separators=(",", ":")).encode())
        for private in (bytes(self.root), b"private-", b"private fixture", b"Permission denied"):
            self.assertNotIn(private, raw)
        return result

    def test_only_expected_digests_and_no_execution(self):
        with patch("subprocess.Popen") as popen, patch("os.system") as system, \
                patch("os.execve") as execute, patch("os.posix_spawn") as spawn:
            for kind in ("rust", "npm", "receipt-harness"):
                with self.subTest(kind=kind):
                    scope = replace(self.scope, kind=kind)
                    report = self.observe(scope, approval=self.approval(scope))
                    self.assertEqual(set(report), {"observed_at", "scope_sha256", "tools"})
                    self.assertEqual(report["observed_at"], 100)
                    body = json.dumps(asdict(scope), sort_keys=True, separators=(",", ":")).encode()
                    digest = hashlib.sha256(b"council/tool-observations/v1\0" + body).hexdigest()
                    self.assertEqual(report["scope_sha256"], digest)
                    self.assertEqual(report["tools"], {
                        name: {"state": "present", "sha256": self.pins[name].sha256}
                        for name in TOOL_NAMES[kind]
                    })
            for attempt in (popen, system, execute, spawn):
                attempt.assert_not_called()

    def assert_unknown(self, result):
        self.assertEqual(set(result), {"status", "reason"})
        self.assertEqual(result["status"], "unknown")
        self.assertRegex(result["reason"], r"^[a-z_]+$")

    def test_no_opt_in_wrong_scope_and_invalid_grant_do_no_io(self):
        tools = self.grant.tools
        bad_pin = replace(tools["rustc"], sha256="invalid")
        with patch("os.open") as opened, patch("os.stat") as stat, patch("os.fstat") as fstat:
            self.assert_unknown(self.observe(self.scope))
            for grant in (None, True, {"approved": True}, replace(self.grant, valid_from=101),
                          replace(self.grant, expires_at=100), replace(self.grant, valid_from=False),
                          replace(self.grant, tools={"cargo": self.pins["cargo"]}),
                          replace(self.grant, tools={**tools, "extra": self.pins["npm"]}),
                          replace(self.grant, tools={**tools, "rustc": bad_pin})):
                self.assert_unknown(self.observe(self.scope, approval=grant))
            for malformed in (replace(self.scope, kind="unrecognized"),
                              replace(self.scope, request_id=""),
                              replace(self.scope, trust_domain="invalid\n"),
                              replace(self.scope, policy_sha256="bad")):
                grant = replace(self.grant, scope=malformed)
                self.assert_unknown(self.observe(malformed, approval=grant))
            for key, other in (("kind", "npm"), ("project", "other"), ("runner", "other"),
                               ("trust_domain", "other"), ("target", "other"),
                               ("policy_sha256", "b" * 64), ("request_id", "other")):
                with self.subTest(field=key):
                    scope = replace(self.scope, **{key: other})
                    self.assert_unknown(self.observe(scope, approval=self.grant))
            for attempt in (opened, stat, fstat):
                attempt.assert_not_called()

    def test_approval_expires_during_measurement(self):
        original = os.open
        now = 100

        def expire(*args, **kwargs):
            nonlocal now
            fd = original(*args, **kwargs)
            now = self.grant.expires_at
            return fd

        with patch("os.open", side_effect=expire):
            self.assert_unknown(self.observe(self.scope, approval=self.grant, clock=lambda: now))
        self.assertEqual(now, self.grant.expires_at)

    def cargo(self):
        return self.observe(self.scope, approval=self.grant)["tools"]["cargo"]

    def test_missing_leaf_is_distinct_from_denied_access(self):
        original = os.open

        def deny(path, *args, **kwargs):
            if Path(path).name == "cargo":
                raise PermissionError(13, "Permission denied", str(self.root / "cargo"))
            return original(path, *args, **kwargs)

        with patch("os.open", side_effect=deny):
            self.assertEqual(self.cargo(), {"state": "inaccessible"})
        (self.root / "cargo").unlink()
        self.assertEqual(self.cargo(), {"state": "absent"})

    def test_wrong_digest_does_not_disclose_unapproved_bytes(self):
        path = self.root / "cargo"
        path.chmod(0o755)
        path.write_bytes(b"private replacement")
        path.chmod(0o555)
        self.assertEqual(self.cargo(), {"state": "changed"})

    def test_unsafe_leaf_is_neither_present_nor_absent(self):
        path = self.root / "cargo"
        unsafe = {"changed", "inaccessible", "unknown"}
        path.chmod(0o755)
        self.assertIn(self.cargo()["state"], unsafe)
        path.chmod(0o444)
        self.assertIn(self.cargo()["state"], unsafe)
        path.chmod(0o555)
        saved = path.rename(self.root / "saved")
        path.hardlink_to(saved)
        self.assertIn(self.cargo()["state"], unsafe)
        path.unlink()
        path.symlink_to(saved)
        self.assertIn(self.cargo()["state"], unsafe)
        path.unlink()
        path.symlink_to(self.root / "missing")
        self.assertIn(self.cargo()["state"], unsafe)
        path.unlink()
        os.mkfifo(path)
        self.assertIn(self.cargo()["state"], unsafe)


if __name__ == "__main__":
    unittest.main()
