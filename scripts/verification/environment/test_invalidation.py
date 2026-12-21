"""Exercise preflight invalidation with synthetic files and host pins only."""
import json
import os
from pathlib import Path
import tempfile
import unittest

from benchmark import fixture, sha256
from benchmark_scratch import ScratchFixture
import preflight
from test_nested import repin


def nested_request(host, run_id):
    workspace, profile = host.request(run_id)
    attempt = host.scratch_root / run_id
    attempt.mkdir(mode=0o700)
    member = workspace.rename(attempt / "src-tauri")
    repin(profile, workspace=str(member))
    return member, profile


def replace_archive(path, data):
    """Replace the file atomically while preserving its modification time."""
    info = path.stat()
    replacement = path.with_name("replacement")
    replacement.write_bytes(data)
    replacement.chmod(0o444)
    os.utime(replacement, ns=(info.st_atime_ns, info.st_mtime_ns))
    replacement.replace(path)


class InvalidationTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))

    def prepare(self, batch, kind, request, reason=None):
        report = batch.prepare(kind, *request, details=True)
        self.assertEqual(report.get("reason"), reason, report)
        self.assertEqual(report["eligible"], reason is None)
        if reason:
            self.assertFalse(batch.inputs)
        else:
            self.assertEqual(report["fingerprint"], report["execution_key"])
            self.assertEqual(len(batch.inputs), report["unique"])
        return report

    def assert_cold_change(self, before, after):
        # Both requests must be adjacent successes. A failure would flush the pool.
        self.assertNotEqual(before["dependency_key"], after["dependency_key"])
        self.assertNotEqual(before["execution_key"], after["execution_key"])
        self.assertEqual(after["objects"], before["objects"])
        self.assertEqual(after["counts"], {"verified": before["unique"]})
        self.assertEqual(after["verified_bytes"], before["verified_bytes"])
        self.assertEqual(after["reused_bytes"], 0)

    def test_nested_npm_lock_edit_with_identical_archive_references(self):
        request = fixture(self.root, "npm")
        workspace, profile = request
        batch = preflight.Batch()
        before = self.prepare(batch, "npm", request)
        lock = workspace / "package-lock.json"
        original = lock.read_bytes()
        doc = json.loads(original)
        doc["packages"]["node_modules/alpha/node_modules/beta"]["optional"] = True
        lock.write_text(json.dumps(doc))
        repin(profile, lock_sha256=sha256(lock.read_bytes()))
        changed = self.prepare(batch, "npm", request)
        self.assert_cold_change(before, changed)

        lock.write_bytes(original)
        self.prepare(batch, "npm", request, "lock_mismatch")

    def test_nested_rust_manifest_and_lock_each_invalidate_reuse(self):
        host = ScratchFixture(self.root)
        first = nested_request(host, "first")
        for name, role in (("Cargo.toml", "manifest"), ("Cargo.lock", "lock")):
            with self.subTest(name=name):
                batch = preflight.Batch(scratch_root=host.scratch_root, nested_rust=True)
                before = self.prepare(batch, "rust", first)
                workspace, profile = nested_request(host, role)
                # Only the measured file changes. Keep the original lock pin fixed.
                data = host.files[name] + b"# changed\n"
                (workspace / name).write_bytes(data)
                repin(profile, **{role + "_sha256": sha256(data)})
                changed = self.prepare(batch, "rust", (workspace, profile))
                self.assert_cold_change(before, changed)

                stale = nested_request(host, role + "-stale")
                (stale[0] / name).write_bytes(data)
                self.prepare(batch, "rust", stale, role + "_mismatch")

    def test_nested_source_pin_changes_only_execution(self):
        host = ScratchFixture(self.root)
        request = nested_request(host, "same")
        workspace, profile = request

        def measure():
            # Separate batches hold the exact attempt path and run ID constant.
            batch = preflight.Batch(scratch_root=host.scratch_root, nested_rust=True)
            return self.prepare(batch, "rust", request)

        before = measure()
        source = workspace / "lib.rs"
        source.write_bytes(b"// changed source\n")
        repin(profile, source_sha256=sha256(source.read_bytes()))
        changed = measure()
        self.assertEqual(before["dependency_key"], changed["dependency_key"])
        self.assertNotEqual(before["execution_key"], changed["execution_key"])

    def test_reordered_profile_preserves_keys_and_reuses_all_bytes(self):
        request = fixture(self.root, "npm")
        profile = request[1]
        batch = preflight.Batch()
        before = self.prepare(batch, "npm", request)
        inputs = batch.inputs
        profile.write_text(json.dumps(json.loads(profile.read_bytes()), sort_keys=True, indent=2))
        after = self.prepare(batch, "npm", request)
        for key in ("dependency_key", "execution_key"):
            self.assertEqual(after[key], before[key])
        self.assertEqual(after["counts"], {"reused": 2})
        self.assertEqual(after["verified_bytes"], 0)
        self.assertEqual(after["reused_bytes"], before["verified_bytes"])
        for key, data in inputs.items():
            self.assertIs(batch.inputs[key], data)

    def test_atomic_archive_replacement_rechecks_bytes_and_blocks_corruption(self):
        for kind in preflight.FILES:
            with self.subTest(kind=kind):
                root = self.root / kind
                root.mkdir()
                request = fixture(root, kind)
                batch = preflight.Batch()
                cold = self.prepare(batch, kind, request)
                _, refs = preflight.inventory(kind, request[0])
                archive = next(iter(refs))
                path = root / "archives" / archive.relative
                original = batch.inputs[archive.key]

                replace_archive(path, original)
                checked = self.prepare(batch, kind, request)
                self.assertEqual(checked["fingerprint"], cold["fingerprint"])
                self.assertEqual(checked["counts"], {"verified": 1, "reused": 1})
                self.assertEqual(checked["objects"][archive.key]["status"], "verified")
                self.assertEqual(checked["verified_bytes"], len(original))
                self.assertEqual(batch.inputs[archive.key], original)

                replace_archive(path, b"!" * len(original))
                failed = self.prepare(batch, kind, request, "corrupt_archive")
                self.assertEqual(failed["counts"], {"corrupt_archive": 1, "reused": 1})
                self.assertEqual(failed["objects"][archive.key]["status"], "corrupt_archive")
                self.assertEqual(failed["reused_bytes"], cold["verified_bytes"] - len(original))

                replace_archive(path, original)
                self.assertEqual(self.prepare(batch, kind, request), cold)

    def test_repinned_rust_checksum_rejects_old_bytes_at_the_same_path(self):
        request = fixture(self.root, "rust")
        workspace, profile = request
        batch = preflight.Batch()
        before = self.prepare(batch, "rust", request)
        _, refs = preflight.inventory("rust", workspace)
        archive = next(iter(refs))
        replacement = b"!" * len(batch.inputs[archive.key])
        digest = sha256(replacement)
        lock = workspace / "Cargo.lock"
        lock.write_text(lock.read_text().replace(archive.digest, digest))
        repin(profile, lock_sha256=sha256(lock.read_bytes()))

        failed = self.prepare(batch, "rust", request, "corrupt_archive")
        self.assertNotEqual(failed["dependency_key"], before["dependency_key"])
        self.assertEqual(failed["counts"], {"corrupt_archive": 1, "verified": 1})
        self.assertEqual(failed["reused_bytes"], 0)

        replace_archive(self.root / "archives" / archive.relative, replacement)
        repaired = self.prepare(batch, "rust", request)
        self.assertEqual(repaired["counts"], {"verified": 2})
        self.assertNotIn(archive.key, batch.inputs)
        self.assertEqual(batch.inputs["sha256:" + digest], replacement)

    def test_moving_trusted_files_without_changing_inodes_invalidates_reuse(self):
        request = fixture(self.root, "rust")
        profile = request[1]
        batch = preflight.Batch()
        before = self.prepare(batch, "rust", request)
        moved = (self.root / "archives").rename(self.root / "other-archives")
        repin(profile, archives=str(moved))
        relocated = self.prepare(batch, "rust", request)
        self.assert_cold_change(before, relocated)

        tools = json.loads(profile.read_bytes())["tools"]
        cargo = Path(tools["cargo"]["path"])
        tools["cargo"]["path"] = str(cargo.rename(cargo.with_name("other-cargo")))
        repin(profile, tools=tools)
        self.assert_cold_change(relocated, self.prepare(batch, "rust", request))

    def test_fresh_directories_cannot_recycle_a_nested_workspace_path(self):
        host = ScratchFixture(self.root)
        batch = preflight.Batch(scratch_root=host.scratch_root, nested_rust=True)
        first = nested_request(host, "first")
        self.prepare(batch, "rust", first)
        workspace = first[0]
        # Keep both old inodes alive. Only the path repeats, with a new run ID.
        workspace.parent.rename(self.root / "retired")
        fresh, profile = nested_request(host, "second")
        fresh.parent.rename(workspace.parent)
        repin(profile, workspace=str(workspace))
        self.prepare(batch, "rust", (workspace, profile), "repeated_workspace")
        recovered = self.prepare(batch, "rust", nested_request(host, "third"))
        self.assertEqual(recovered["counts"], {"verified": 36})


if __name__ == "__main__":
    unittest.main()
