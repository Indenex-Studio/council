"""Private scratch boundaries and archive-only hits with synthetic host pins."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from benchmark import fixture, sha256
from benchmark_scratch import ScratchFixture
import preflight


def change(profile, **kw):
    profile.write_text(json.dumps({**json.loads(profile.read_bytes()), **kw}))


class ScratchTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.host = ScratchFixture(self.root)
        self.batch = preflight.Batch(scratch_root=self.host.scratch_root)

    def check(self, request, reason=None):
        report = self.batch.prepare("rust", *request)
        self.assertEqual(report.get("reason"), reason, report)
        self.assertEqual(report["eligible"], reason is None)
        self.assertEqual(len(self.batch.inputs), 0 if reason else 36)
        self.assertNotIn(str(self.root), json.dumps(report))
        return report

    def test_distinct_executions_and_exact_archive_identity(self):
        cold = self.check(self.host.request("a"))
        originals = self.batch.inputs
        workspace, profile = self.host.request("b", compact=True)
        (workspace / "lib.rs").write_bytes(b"// new execution source")
        change(profile, source_sha256=sha256((workspace / "lib.rs").read_bytes()))
        warm = self.check((workspace, profile))
        self.assertEqual(cold["dependency_key"], warm["dependency_key"])
        self.assertNotEqual(cold["execution_key"], warm["execution_key"])
        self.assertEqual(warm["counts"], {"reused": 36})
        for k, v in originals.items():
            self.assertIs(self.batch.inputs[k], v)
        self.assertFalse((workspace / "target").exists())
        self.batch = preflight.Batch(scratch_root=self.host.scratch_root)
        self.assertEqual(self.check(self.host.request("c"))["counts"], {"verified": 36})

    def test_changed_dependency_scope_always_cold(self):
        for key, value in (
            ("runner", "second"), ("project", "second"), ("trust_domain", "second"),
            ("target", "aarch64-unknown-linux-gnu"), ("policy_sha256", "a" * 64),
            ("runner_image_sha256", "b" * 64), ("original_lock_sha256", "c" * 64),
            ("flags", ["--lib", "--frozen"]), ("tools", None),
            ("manifest_sha256", "Cargo.toml"), ("lock_sha256", "Cargo.lock"),
        ):
            with self.subTest(field=key):
                self.batch = preflight.Batch(scratch_root=self.host.scratch_root)
                cold = self.check(self.host.request("baseline"))
                ws, profile = self.host.request("other")
                if key == "tools":
                    value = json.loads(profile.read_bytes())["tools"]
                    value["rustc"]["version"] = "2.0.0"
                if key in ("manifest_sha256", "lock_sha256"):
                    path = ws / value
                    path.write_bytes(path.read_bytes() + b"\n")
                    value = sha256(path.read_bytes())
                change(profile, **{key: value})
                changed = self.check((ws, profile))
                self.assertEqual(changed["reused_bytes"], 0)
                for field in ("dependency_key", "execution_key"):
                    self.assertNotEqual(cold[field], changed[field])

    def test_source_and_run_are_execution_only(self):
        ws, profile = self.host.request("run")
        baseline = self.check((ws, profile))
        for field, value in (("run_id", "another"), ("source_sha256", sha256(b"other"))):
            with self.subTest(field=field):
                # Compare independently derived identities. No pool survives a batch.
                self.batch = preflight.Batch(scratch_root=self.host.scratch_root)
                original = profile.read_bytes()
                change(profile, **{field: value})
                changed = self.check((ws, profile))
                self.assertEqual(baseline["dependency_key"], changed["dependency_key"])
                self.assertNotEqual(baseline["execution_key"], changed["execution_key"])
                self.assertEqual(changed["reused_bytes"], 0)
                profile.write_bytes(original)

    def test_23_record_repin_cannot_hide_missing_archives(self):
        ws, profile = self.host.request("short")
        lock = ws / "Cargo.lock"
        # Preamble, root and just 23 registry entries.
        lock.write_text("[[package]]".join(lock.read_text().split("[[package]]")[:25]))
        change(profile, lock_sha256=sha256(lock.read_bytes()))
        self.check((ws, profile), "invalid_receipt_lock")

    def test_npm_only_reuses_bytes_and_rejects_install_tree(self):
        root = self.root / "npm"
        root.mkdir()
        project, profile = fixture(root, "npm")
        pins = json.loads(profile.read_bytes())
        scratch = root / "scratch"
        scratch.mkdir(mode=0o700)
        batch = preflight.Batch(scratch_root=scratch)
        for name in ("first", "second", "installed"):
            ws = scratch / name
            ws.mkdir(mode=0o700)
            for file in preflight.FILES["npm"]:
                (ws / file).write_bytes((project / file).read_bytes())
            change(profile, workspace=str(ws), run_id=name, source_sha256=sha256(b"fixture"),
                   original_lock_sha256=pins["lock_sha256"])
            modules = ws / "node_modules"
            if name == "installed":
                modules.mkdir()
            report = batch.prepare("npm", ws, profile)
            if name == "installed":
                self.assertEqual(report["reason"], "existing_output")
                self.assertFalse(batch.inputs)
                self.assertTrue(modules.is_dir())
            else:
                self.assertFalse(modules.exists())
                self.assertEqual(report["counts"], {"verified" if name == "first" else "reused": 2})
                self.assertEqual(report["references"], 3)

    def test_host_approval_and_fresh_paths(self):
        first = self.host.request("first")
        self.check(first)
        self.check(first, "repeated_workspace")
        self.check(self.host.request("first"), "repeated_run")
        renamed = first[0].rename(self.host.scratch_root / "renamed")
        change(first[1], run_id="renamed", workspace=str(renamed))
        self.check((renamed, first[1]), "repeated_workspace")
        ws, profile = self.host.request("elsewhere")
        self.check((ws, first[1]), "workspace_mismatch")
        sibling = ws.rename(self.root / "scratch-other")
        change(profile, workspace=str(sibling))
        self.check((sibling, profile), "unapproved_workspace")
        ws.symlink_to(sibling, target_is_directory=True)
        self.check((ws, profile), "unsafe_scratch")
        ws, profile = self.host.request("public")
        ws.chmod(0o755)
        self.check((ws, profile), "unsafe_scratch")
        ws, profile = self.host.request("used")
        (ws / "target").mkdir()
        self.check((ws, profile), "existing_output")
        self.assertTrue((ws / "target").is_dir())

    def test_corrupt_or_missing_input_flushes_the_batch(self):
        self.check(self.host.request("first"))
        sample = self.host.archives[-1]
        saved = sample.rename(self.root / "saved")
        sample.write_bytes(b"!" * saved.stat().st_size)
        sample.chmod(0o444)
        self.check(self.host.request("corrupt"), "corrupt_archive")
        for path in self.host.archives[23:]:
            path.rename(self.root / path.name)
        short = self.check(self.host.request("partial"), "missing_archive")
        self.assertEqual(short["counts"], {"verified": 23, "missing_archive": 13})
        for path in self.host.archives[23:-1]:
            (self.root / path.name).rename(path)
        saved.rename(sample)
        self.assertEqual(self.check(self.host.request("restored"))["counts"], {"verified": 36})
        Path(self.host.spec["tools"]["cargo"]["path"]).rename(self.root / "missing")
        self.check(self.host.request("no-cargo"), "missing_tool")

    def test_cli_profiles_cannot_grant_their_own_root(self):
        first, second = self.host.request("one"), self.host.request("two")
        self.assertEqual(preflight.Batch().prepare("rust", *first)["reason"], "invalid_profile")
        args = [sys.executable, "-IB", preflight.__file__, "rust",
                "--scratch-root", self.host.scratch_root]
        for ws, profile in (first, second):
            args += ["--workspace", ws, "--profile", profile]
        result = subprocess.run(args, env={}, capture_output=True, timeout=5, check=True)
        a, b = json.loads(result.stdout)["requests"]
        self.assertEqual(a["counts"], {"verified": 36})
        self.assertEqual(b["counts"], {"reused": 36})
        self.assertNotEqual(a["execution_key"], b["execution_key"])


if __name__ == "__main__":
    unittest.main()
