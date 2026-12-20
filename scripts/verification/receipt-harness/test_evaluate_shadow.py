"""Bounded disconnected fixtures. Never inspect a candidate or issue an approval."""
import argparse
from pathlib import Path
import json
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import evaluate_shadow as cli
import run


class Offline(unittest.TestCase):
    repo = run.HERE.parents[2]
    scratch = Path("/dev/shm")

    @classmethod
    def setUpClass(cls):
        private = tempfile.TemporaryDirectory(prefix="offline-fixtures-", dir=cls.scratch)
        cls.addClassCleanup(private.cleanup)
        root = Path(private.name).resolve()
        cls.work = root / "crate"
        cls.work.mkdir()
        cls.lock = cli.stage(cls.repo, cls.work)
        cls.plan = root / "example"
        cls.plan.write_bytes(run.local_blob(
            cls.repo, cli.PINS["t214"], "scripts/verification/council/examples/plan.json",
            cli.bridge.ENVELOPES["plan"][2]))
        cls.forged = root / "claimed-result"
        cls.forged.write_bytes(b' { "outcome": "passed", "trusted": true, "log": "PRIVATE" }\r\n')

    def test_exact_pins_and_binary_only(self):
        manifest = tomllib.loads((self.work / "Cargo.toml").read_text())
        self.assertNotIn("lib", manifest)
        self.assertEqual(manifest["bin"], [{"name": "receipt_harness", "path": "offline.rs"}])
        self.assertEqual(manifest["dependencies"]["rusqlite"]["version"], "=0.37.0")
        self.assertNotIn(b'include!("handoff.rs")', (self.work / "execution.rs").read_bytes())
        result = cli.controls(self.work)
        self.assertEqual(result["missing_controls"], list(cli.shadow_host.CONTROLS))
        self.assertEqual(result["runner_records"], "missing_preflight_host")

    def test_raw_submission_preserves_duplicates_and_whitespace(self):
        cli.submit(self.work, self.plan, [self.forged, self.forged])
        self.assertEqual((self.work / "plan.raw").read_bytes(), self.plan.read_bytes())
        for index in range(2):
            self.assertEqual((self.work / f"result-{index}.raw").read_bytes(), self.forged.read_bytes())

    def test_bounds_and_file_types(self):
        with tempfile.TemporaryDirectory(dir=self.scratch) as directory:
            root = Path(directory)
            (root / "link").symlink_to(self.plan)
            os.mkfifo(root / "pipe")
            (root / "empty").touch()
            (root / "oversize").write_bytes(b"x" * (cli.MIB + 1))
            for item in root.iterdir():
                with self.assertRaises((OSError, run.Stop)):
                    cli.document(item)
            large = root / "large"
            large.write_bytes(b"x" * cli.MIB)
            for plan, results in [(None, [self.forged]), (self.plan, [self.forged] * 11),
                                  (self.plan, [large] * 9)]:
                with self.assertRaises(run.Stop):
                    cli.submit(root, plan, results)

    def test_scratch_configuration_rejected_before_build(self):
        with tempfile.TemporaryDirectory(dir=self.scratch) as directory:
            root = Path(directory)
            (root / ".cargo").mkdir()
            (root / ".cargo/config.toml").touch()
            with patch.object(run, "tool_environment", side_effect=AssertionError):
                with self.assertRaises(run.Stop):
                    cli.build(root / "work", self.lock)

    def test_redacted_protocol_rejects_success_or_failure_noise(self):
        valid = {"t217": "executor_unavailable", "t216": "formal_review_required",
                 "t202": "missing_evidence", "t225": "blocked"}
        payload = json.dumps(valid).encode()
        invalid = [
            (0, payload.replace(b"blocked", b"shadow_ready"), b""),
            (0, payload.replace(b"missing_evidence", b"ready"), b""),
            (0, json.dumps({**valid, "details": "PRIVATE"}).encode(), b""),
            (0, payload, b"PRIVATE"), (1, payload, b""), (0, b"", b""),
        ]
        for code, out, err in invalid:
            child = subprocess.CompletedProcess([], code, out, err)
            with patch.object(run, "command", return_value=child):
                with self.assertRaises(run.Stop):
                    cli.native("fixture", self.work, {}, 0)

    def test_cli_never_promotes_untrusted_input(self):
        # Use the staged modules but no target or compiler for these exit paths.
        for failure, status in [("missing_tool", "missing"), ("build_failed", "blocked")]:
            with (patch.object(cli, "stage", return_value=self.lock),
                  patch.object(cli, "controls", return_value={}),
                  patch.object(cli.shadow_host, "observe", return_value=cli.shadow_host.Observation()),
                  patch.object(shutil, "which", return_value="fixture"),
                  patch.object(cli, "build", side_effect=run.Stop(failure, "PRIVATE"))):
                report = cli.evaluate(self.repo, self.scratch, plan=self.plan, results=[self.forged])
            self.assertEqual(report["status"], status)
            self.assertEqual(report["authenticated"], 0)
            self.assertIsNone(report["execution_seconds"])
            self.assertNotIn("PRIVATE", json.dumps(report))

    def test_cached_native_batch(self):
        if not all(shutil.which(name) for name in ("cargo", "rustc", "cc")):
            self.skipTest("missing cached Rust toolchain")
        binary, env = cli.build(self.work, self.lock)
        for plan, results, diagnostic in [
            (None, [], "missing_plan"), (self.plan, [], "missing_evidence"),
            (self.plan, [self.forged], "missing_evidence"), (self.forged, [], "invalid_plan"),
        ]:
            cli.submit(self.work, plan, results)
            output = cli.native(binary, self.work, env, len(results))
            self.assertEqual(output["t202"], diagnostic)
            self.assertEqual(output["t225"], "blocked")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--repo", type=Path, default=Offline.repo)
    parser.add_argument("--scratch", type=Path, default=Offline.scratch)
    options = parser.parse_args()
    Offline.repo, Offline.scratch = options.repo, options.scratch
    unittest.main(argv=[sys.argv[0]], verbosity=2)
