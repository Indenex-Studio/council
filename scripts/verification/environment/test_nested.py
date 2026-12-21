"""Host-approved ATTEMPT/src-tauri workspaces with synthetic pins. Nothing is built."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from benchmark_scratch import ScratchFixture
import claims
import preflight


def repin(profile, **kw):
    profile.write_text(json.dumps({**json.loads(profile.read_bytes()), **kw}))


class NestedTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/dev/shm")))
        self.host = ScratchFixture(self.root)
        self.scratch = self.host.scratch_root
        self.batch = self.nested()

    def nested(self):
        return preflight.Batch(scratch_root=self.scratch, nested_rust=True)

    def request(self, run_id, member="src-tauri"):
        """Place the fixture's files in a fresh private attempt, like a checkout."""
        flat, profile = self.host.request(run_id)
        attempt = Path(tempfile.mkdtemp(prefix="attempt-", dir=self.scratch))
        workspace = attempt / member
        workspace.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        flat.rename(workspace)
        repin(profile, workspace=str(workspace))
        return workspace, profile

    def check(self, request, reason=None, *, batch=None, kind="rust"):
        batch = batch or self.batch
        report = batch.prepare(kind, *request)
        self.assertEqual(report.get("reason"), reason, report)
        self.assertEqual(report["eligible"], reason is None)
        self.assertEqual(len(batch.inputs), 0 if reason else 36)
        self.assertNotIn(str(self.root), json.dumps(report))
        return report

    def test_matching_attempts_share_bytes_with_unique_executions_and_outputs(self):
        first, second = self.request("a"), self.request("b")
        cold = self.check(first)
        originals = self.batch.inputs
        warm = self.check(second)
        self.assertEqual(cold["counts"], {"verified": 36})
        self.assertEqual(warm["counts"], {"reused": 36})
        self.assertEqual(warm["verified_bytes"], 0)
        self.assertEqual(warm["reused_bytes"], cold["verified_bytes"])
        for key, data in originals.items():
            self.assertIs(self.batch.inputs[key], data)
        self.assertEqual(cold["dependency_key"], warm["dependency_key"])
        self.assertNotEqual(cold["execution_key"], warm["execution_key"])
        outputs = [workspace / "target" for workspace, _ in (first, second)]
        for output in outputs:
            self.assertFalse(output.exists())
            output.mkdir()
        self.assertFalse(outputs[0].samefile(outputs[1]))

    def test_layout_needs_literal_host_approval(self):
        request = self.request("nested")
        self.check(request, "unapproved_workspace", batch=preflight.Batch(scratch_root=self.scratch))
        repin(request[1], nested_rust=True)
        self.check(request, "invalid_profile")
        for options in ({"nested_rust": True}, {"scratch_root": self.scratch, "nested_rust": 1},
                        {"scratch_root": self.scratch, "nested_rust": "src-tauri"}):
            with self.subTest(options=options), self.assertRaises(preflight.Blocked):
                preflight.Batch(**options)

    def test_only_the_fixed_member_of_a_direct_attempt(self):
        self.check(self.host.request("direct"), "unapproved_workspace")
        for member in ("app", "src-tauri2", "Src-Tauri", "src-tauri/app", "app/src-tauri"):
            with self.subTest(member=member):
                self.check(self.request("run", member), "unapproved_workspace")
        ws, profile = self.request("wrong")
        self.check((ws, profile), "unapproved_workspace", kind="npm")
        self.check((ws / ".." / "src-tauri", profile), "unsafe_path")
        # src-tauri directly below the root is an attempt, not its member.
        direct = ws.rename(self.scratch / "src-tauri")
        repin(profile, workspace=str(direct))
        self.check((direct, profile), "unapproved_workspace")

    def test_symlink_escapes(self):
        ws, profile = self.request("member")
        outside = ws.rename(self.root / "outside")
        ws.symlink_to(outside, target_is_directory=True)
        self.check((ws, profile), "unsafe_scratch")

        ws, profile = self.request("attempt")
        outside = ws.parent.rename(self.root / "outside-attempt")
        ws.parent.symlink_to(outside, target_is_directory=True)
        self.check((ws, profile), "unsafe_scratch")

        for name, role in (("Cargo.toml", "manifest"), ("Cargo.lock", "lock")):
            ws, profile = self.request(role)
            outside = (ws / name).rename(self.root / name)
            (ws / name).symlink_to(outside)
            self.check((ws, profile), "unsafe_" + role)

        ws, profile = self.request("output")
        (ws / "target").symlink_to(self.root / "absent")
        self.check((ws, profile), "existing_output")

        # An approved root reached through a link blocks at the first open.
        ws, profile = self.request("root")
        alias = self.root / "alias"
        alias.symlink_to(self.root, target_is_directory=True)
        linked = alias / ws.relative_to(self.root)
        repin(profile, workspace=str(linked))
        batch = preflight.Batch(scratch_root=alias / "scratch", nested_rust=True)
        self.check((linked, profile), "unsafe_manifest", batch=batch)

    def test_existing_checks_cover_both_levels(self):
        for level in ("attempt", "member"):
            with self.subTest(level=level):
                ws, profile = self.request(level)
                (ws if level == "member" else ws.parent).chmod(0o755)
                self.check((ws, profile), "unsafe_scratch")
        ws, profile = self.request("used")
        (ws / "target").mkdir()
        self.check((ws, profile), "existing_output")
        # The boundary is the whole scratch root, not just src-tauri.
        ws, profile = self.request("profile")
        self.check((ws, profile.rename(ws.parent / "profile.json")), "unsafe_profile")
        ws, profile = self.request("archives")
        repin(profile, archives=str(ws.parent / "archives"))
        self.check((ws, profile), "unsafe_archives")
        ws, profile = self.request("tool")
        tools = json.loads(profile.read_bytes())["tools"]
        tools["cc"]["path"] = str(ws.parent / "cc")
        repin(profile, tools=tools)
        self.check((ws, profile), "unsafe_tool")

    def test_neither_directory_can_repeat(self):
        ws, profile = self.request("first")
        self.check((ws, profile))
        self.check((ws, profile), "repeated_workspace")
        self.check(self.request("first"), "repeated_run")
        # The same attempt directory, renamed and given a new src-tauri.
        fresh, profile = self.request("renamed")
        attempt = ws.parent.rename(self.scratch / "renamed")
        old = (attempt / "src-tauri").rename(self.root / "old")
        moved = fresh.rename(attempt / "src-tauri")
        repin(profile, workspace=str(moved))
        self.check((moved, profile), "repeated_workspace")
        # The same src-tauri directory, moved into a new attempt.
        fresh, profile = self.request("moved")
        fresh.rename(self.root / "unused")
        old.rename(fresh)
        self.check((fresh, profile), "repeated_workspace")

    def test_no_reuse_across_scopes(self):
        for field, value in (("project", "second"), ("runner", "second"),
                             ("trust_domain", "second"), ("policy_sha256", "a" * 64),
                             ("runner_image_sha256", "b" * 64), ("original_lock_sha256", "c" * 64)):
            with self.subTest(field=field):
                batch = self.nested()
                cold = self.check(self.request("baseline"), batch=batch)
                ws, profile = self.request("other")
                repin(profile, **{field: value})
                changed = self.check((ws, profile), batch=batch)
                self.assertEqual(changed["counts"], {"verified": 36})
                self.assertNotEqual(cold["dependency_key"], changed["dependency_key"])

    def test_direct_and_nested_layouts_have_separate_keys(self):
        flat = self.check(self.host.request("same"),
                          batch=preflight.Batch(scratch_root=self.scratch))
        nested = self.check(self.request("same"))
        self.assertEqual(nested["counts"], {"verified": 36})
        for field in ("dependency_key", "execution_key"):
            self.assertNotEqual(flat[field], nested[field])

    def test_failure_empties_the_pool(self):
        self.check(self.request("first"))
        sample = self.host.archives[-1]
        saved = sample.rename(self.root / "saved")
        self.check(self.request("missing"), "missing_archive")
        saved.rename(sample)
        self.assertEqual(self.check(self.request("restored"))["counts"], {"verified": 36})

    def test_session_still_rejects_nested_attempts(self):
        ws, profile = self.request("session")
        spec = json.loads(profile.read_bytes())
        pins, _ = preflight.inventory("rust", ws)
        execution = preflight.environment("rust", ws, pins, profile, self.scratch, True)[1]
        scope = claims.Scope(spec["project"], spec["trust_domain"], spec["runner"], "host-1",
                             execution)
        with claims.Session() as session:
            report, inputs = session.prepare(scope, "rust", ws, profile, scratch_root=self.scratch)
        self.assertEqual(report, {"status": "blocked", "reason": "unapproved_workspace"})
        self.assertFalse(inputs)

    def test_cli_opt_in(self):
        base = [sys.executable, "-IB", preflight.__file__]
        scratch = ["--scratch-root", self.scratch]
        requests = []
        for run in ("one", "two"):
            ws, profile = self.request(run)
            requests += ["--workspace", ws, "--profile", profile]

        def cli(args, code):
            result = subprocess.run(base + args, env={}, capture_output=True, timeout=5)
            self.assertEqual(result.returncode, code, result.stderr)
            return json.loads(result.stdout)["requests"] if code != 2 else None

        first, second = cli(["rust", "--nested-rust", *scratch, *requests], 0)
        self.assertEqual(first["counts"], {"verified": 36})
        self.assertEqual(second["counts"], {"reused": 36})
        self.assertNotEqual(first["execution_key"], second["execution_key"])
        for report in cli(["rust", *scratch, *requests], 1):
            self.assertEqual(report["reason"], "unapproved_workspace")
        cli(["npm", "--nested-rust", *scratch, *requests], 2)
        cli(["rust", "--nested-rust"], 2)


if __name__ == "__main__":
    unittest.main()
