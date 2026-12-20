"""Offline preflight tests. All writes stay in private, disposable RAM directories."""
from copy import deepcopy
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from benchmark import fixture, sha256
import preflight


class PreflightTests(unittest.TestCase):
    def setup_fixture(self, kind="rust"):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.workspace, self.profile = fixture(self.root, kind)
        self.kind = kind
        self.spec = json.loads(self.profile.read_bytes())
        self.manifest, self.lock = (self.workspace / name for name in preflight.FILES[kind])
        self.batch = preflight.Batch()
        _, refs = preflight.inventory(kind, self.workspace)
        self.archives = [self.root / "archives" / a.relative for a in refs]

    def prepare(self, reason=None):
        report = self.batch.prepare(self.kind, self.workspace, self.profile, details=True)
        self.assertEqual(report.get("reason"), reason, report)
        self.assertEqual(report["eligible"], reason is None, report)
        self.assertNotIn(str(self.root), json.dumps(report))
        if reason:
            self.assertFalse(self.batch.inputs)
        return report

    def test_exact_hits_only_inside_one_batch(self):
        for kind in preflight.FILES:
            with self.subTest(kind=kind):
                self.setup_fixture(kind)
                cold = self.prepare()
                self.assertEqual(cold["counts"], {"verified": 2})
                self.assertEqual(cold["references"], 3 if kind == "npm" else 2)
                self.assertEqual(cold["verified_bytes"], 8192)
                before = self.batch.inputs
                with self.assertRaises(TypeError):
                    before["extra"] = b"modified"
                warm = self.prepare()
                self.assertEqual(warm["counts"], {"reused": 2})
                self.assertEqual(warm["verified_bytes"], 0)
                self.assertEqual(warm["reused_bytes"], 8192)
                for key, data in before.items():
                    self.assertIsInstance(data, bytes)
                    self.assertIs(self.batch.inputs[key], data)
                self.batch = preflight.Batch()
                self.assertEqual(self.prepare(), cold)

    def test_t219_job_tokens(self):
        self.setup_fixture()
        prefix = ["--lib", "--no-run", "--frozen"]
        suffix = ["--message-format=json-render-diagnostics"]

        def jobs(tokens, reason=None):
            self.spec["flags"] = prefix + tokens + suffix
            self.profile.write_text(json.dumps(self.spec))
            return self.prepare(reason)

        split = jobs(["-j", "2"])
        joined = jobs(["-j2"])
        self.assertEqual(split["fingerprint"], joined["fingerprint"])
        self.assertEqual(joined["counts"], {"reused": 2})
        for bad in (["-j"], ["2"], ["-j 2"], ["-j", "02"], ["-j", 2], ["-j", "3"],
                    ["--jobs=2"], ["-j=2"], ["-j2", "-j2"], ["-j", "2", "-j2"],
                    ["-j2", "-j", "2"], ["-j", "2", "-j", "2"], ["-j2", "-j", "1"],
                    ["--no-default-features", "--all-features"]):
            with self.subTest(bad=bad):
                jobs(bad, "invalid_flags")
        with self.assertRaises(preflight.Blocked):
            preflight.normalized_flags("npm", ["--offline", "--ignore-scripts", "-j", "2"])

    def test_receipt_root_cannot_opt_into_a_smaller_lock(self):
        self.setup_fixture()
        for path in (self.manifest, self.lock):
            path.write_text(path.read_text().replace('"fixture"', '"receipt_harness"')
                            .replace('version = "1.0.0"', 'version = "0.0.0"', 1))
        self.prepare("invalid_receipt_lock")

    def test_fingerprint_partitions_all_host_facts(self):
        self.setup_fixture()
        original = self.prepare()
        for field, value in (
            ("project", "other"), ("runner", "other"), ("trust_domain", "other"),
            ("target", "aarch64-unknown-linux-gnu"), ("policy_sha256", "1" * 64),
            ("runner_image_sha256", "2" * 64), ("flags", ["--frozen", "--lib"]),
            ("flags", ["--lib", "--frozen", "-j2"]),
        ):
            with self.subTest(field=field, value=value):
                self.profile.write_text(json.dumps({**self.spec, field: value}))
                changed = self.prepare()
                self.assertNotEqual(changed["fingerprint"], original["fingerprint"])
                self.assertEqual(changed["reused_bytes"], 0)
                self.profile.write_text(json.dumps(self.spec))
                self.assertEqual(self.prepare(), original)
        self.spec["tools"]["rustc"]["version"] = "1.2.3"
        self.profile.write_text(json.dumps(self.spec))
        self.assertNotEqual(self.prepare()["fingerprint"], original["fingerprint"])

    def test_exact_path_and_file_pins(self):
        self.setup_fixture()
        before = self.prepare()["fingerprint"]
        self.workspace = self.workspace.rename(self.root / "moved")
        self.prepare("workspace_mismatch")
        self.spec["workspace"] = str(self.workspace)
        self.profile.write_text(json.dumps(self.spec))
        after = self.prepare()["fingerprint"]
        self.assertNotEqual(before, after)
        for name, field in zip(preflight.FILES["rust"], ("manifest", "lock")):
            path = self.workspace / name
            path.write_bytes(path.read_bytes() + b"\n")
            self.prepare(field + "_mismatch")
            self.spec[field + "_sha256"] = sha256(path.read_bytes())
            self.profile.write_text(json.dumps(self.spec))
            repinned = self.prepare()["fingerprint"]
            self.assertNotEqual(after, repinned)
            after = repinned

    def test_changed_archive_and_missing_sibling_invalidate_warm_batch(self):
        for kind in preflight.FILES:
            with self.subTest(kind=kind):
                self.setup_fixture(kind)
                cold = self.prepare()
                first, second = self.archives
                previous = self.batch.inputs
                original = first.read_bytes()
                stamp = first.stat().st_mtime_ns
                first.chmod(0o644)
                first.write_bytes(b"!" * len(original))
                first.chmod(0o444)
                os.utime(first, ns=(stamp, stamp))
                moved = second.rename(self.root / "absent")
                failed = self.prepare("corrupt_archive")
                self.assertEqual(failed["counts"], {"corrupt_archive": 1, "missing_archive": 1})
                self.assertIn(original, previous.values())
                first.chmod(0o644)
                first.write_bytes(original)
                first.chmod(0o444)
                moved.rename(second)
                self.assertEqual(self.prepare(), cold)

    def test_limits_and_nonregular_inputs(self):
        self.setup_fixture()
        with patch.object(preflight, "MAX_TOTAL", 4096):
            self.prepare("batch_too_large")
        with patch.object(preflight, "MAX_OBJECT", 4095):
            self.prepare("invalid_archive_size")
        first = self.archives[0]
        first.chmod(0o644)
        self.prepare("writable_archive")
        saved = first.rename(self.root / "saved")
        first.symlink_to(saved)
        self.prepare("unsafe_archive")
        first.unlink()
        first.hardlink_to(saved)
        self.prepare("unsafe_archive")
        first.unlink()
        os.mkfifo(first)
        self.prepare("unsafe_archive")
        parent = first.parent.rename(self.root / "relocated")
        first.parent.symlink_to(parent, target_is_directory=True)
        self.prepare("unsafe_archive")

    def test_absent_or_corrupt_tools_and_profile(self):
        self.setup_fixture("npm")
        self.prepare()
        node = Path(self.spec["tools"]["node"]["path"])
        node.chmod(0o755)
        node.write_bytes(b"wrong")
        self.assertEqual(self.prepare("tool_mismatch")["tool"], "node")
        node.unlink()
        self.assertEqual(self.prepare("missing_tool")["tool"], "node")
        self.profile.write_text('{"runner":"x","runner":"x"}')
        self.prepare("duplicate_key")
        self.profile.unlink()
        self.prepare("missing_profile")
        self.manifest.unlink()
        self.prepare("missing_manifest")

    def test_no_unsafe_overrides_or_paths(self):
        self.setup_fixture("npm")
        for field, value, reason in (
            ("flags", ["--offline"], "invalid_flags"),
            ("flags", self.spec["flags"] + ["--ignore-scripts=false"], "invalid_flags"),
            ("flags", self.spec["flags"] + ["--no-offline"], "invalid_flags"),
            ("trust_domain", "", "invalid_scope"),
            ("archives", str(self.workspace / "node_modules"), "unsafe_archives"),
            ("archives", "relative", "unsafe_path"),
            ("archives", str(self.root / "archives/../archives"), "unsafe_path"),
            ("extra", "do-not-print", "invalid_profile"),
        ):
            with self.subTest(field=field, value=value):
                self.profile.write_text(json.dumps({**self.spec, field: value}))
                self.assertNotIn("do-not-print", json.dumps(self.prepare(reason)))
        spec = deepcopy(self.spec)
        spec["tools"]["node"]["path"] = str(self.workspace / "node")
        self.profile.write_text(json.dumps(spec))
        self.prepare("unsafe_tool")
        self.profile = self.profile.rename(self.workspace / "profile.json")
        self.prepare("unsafe_profile")

    def test_malformed_locks_and_unsupported_sources(self):
        for kind, registry, integrity in (
            ("rust", "registry+https://github.com/rust-lang/crates.io-index", 'checksum = "'),
            ("npm", "https://registry.npmjs.org", "sha512-"),
        ):
            with self.subTest(kind=kind):
                self.setup_fixture(kind)
                lock = self.lock.read_text()
                self.lock.write_text(lock.replace(registry, "file:///unexpected"))
                self.prepare("unsupported_source")
                self.lock.write_text(lock.replace(integrity, integrity + "x"))
                self.prepare("invalid_checksum")
                self.lock.write_text("{")
                self.prepare("invalid_input")
                self.lock.unlink()
                self.prepare("missing_lock")

    def test_cli_batch_and_inventory_no_environment_discovery(self):
        self.setup_fixture("npm")
        args = [sys.executable, "-IB", preflight.__file__, "npm", "--workspace", str(self.workspace)]
        (self.workspace / ".npmrc").write_text("fixture-private")
        (self.workspace / "node_modules").mkdir()

        def cli(options, code):
            result = subprocess.run(args + options, cwd=self.workspace, timeout=5,
                                    env={"PATH": str(self.workspace), "NODE_OPTIONS": "fixture-private"},
                                    capture_output=True)
            self.assertEqual(result.returncode, code, result.stderr)
            self.assertEqual(result.stderr, b"")
            self.assertNotIn(b"fixture-private", result.stdout)
            self.assertNotIn(bytes(self.root), result.stdout)
            return json.loads(result.stdout)["requests"]

        inventory, = cli([], 1)
        self.assertFalse(inventory["eligible"])
        self.assertEqual(inventory["reason"], "missing_profile")
        cold, warm = cli(["--profile", str(self.profile)] * 2, 0)
        self.assertEqual(cold["counts"], {"verified": 2})
        self.assertEqual(warm["counts"], {"reused": 2})
        self.assertTrue((self.workspace / "node_modules").is_dir())


if __name__ == "__main__":
    unittest.main()
