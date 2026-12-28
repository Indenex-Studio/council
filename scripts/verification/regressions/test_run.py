"""Offline runner checks. No Rust installation or review branches required."""

from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib
import unittest
from unittest.mock import patch

import run


def artifact(package, name):
    return json.dumps({
        "reason": "compiler-artifact",
        "target": {"kind": ["test"], "name": name},
        "executable": str(package / "target/debug/deps" / f"{name}-abc"),
    })


class RunnerTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.sources = self.root / 'source "files"'
        self.sources.mkdir()
        for name in run.EXPECTED:
            (self.sources / f"{name}.rs").touch()
        self.output = self.enterContext(redirect_stdout(io.StringIO()))

    def test_discovery_and_isolated_manifest(self):
        (self.sources / "another.rs").touch()
        (self.sources / "README.md").touch()
        targets = run.discover(self.sources)
        self.assertEqual(list(targets), ["another", *sorted(run.EXPECTED)])
        package = run.generate(self.root, targets)
        manifest = tomllib.loads((package / "Cargo.toml").read_text())
        self.assertEqual(manifest.pop("test"), [
            {"name": name, "path": str(path)} for name, path in targets.items()
        ])
        self.assertEqual(manifest, tomllib.loads((run.TEMPLATE / "Cargo.toml").read_text()))
        self.assertEqual(
            (package / "Cargo.lock").read_bytes(), (run.TEMPLATE / "Cargo.lock").read_bytes()
        )

    def test_missing_file_cannot_be_replaced_by_an_extra_target(self):
        (self.sources / "impact_5.rs").rename(self.sources / "extra.rs")
        with self.assertRaisesRegex(ValueError, "missing regressions.*impact_5.rs"):
            run.discover(self.sources)

    def test_reject_symlinks_and_invalid_target_names(self):
        (self.sources / "linked.rs").symlink_to(self.sources / "impact_5.rs")
        with self.assertRaisesRegex(ValueError, "invalid regression source"):
            run.discover(self.sources)
        (self.sources / "linked.rs").unlink()
        (self.sources / "not a name.rs").touch()
        with self.assertRaisesRegex(ValueError, "invalid regression source"):
            run.discover(self.sources)

    def test_verified_blobs_preserve_import_paths(self):
        self.assertEqual(run.PINS.keys(), run.EXPECTED.keys())
        responses = []
        for name in run.PINS:
            path = f"scripts/verification/regressions/{name}.rs"
            diff = f":000000 100644 {'0' * 40} {'a' * 40} A\t{path}\n"
            responses.extend([diff.encode(), name.encode()])
        with patch.object(run, "git", side_effect=responses) as git:
            sources = run.materialize(self.root)
        for index, (name, revision) in enumerate(run.PINS.items()):
            diff, read = git.call_args_list[2 * index:2 * index + 2]
            self.assertEqual(diff.args[-3:], (run.BASE, revision, "--"))
            self.assertEqual(read.args, ("cat-file", "blob", "a" * 40))
            self.assertEqual((sources / f"{name}.rs").read_text(), name)
        run.generate(self.root, run.discover(sources))
        imported = sources / "../../../src-tauri/src/optimization/impact.rs"
        self.assertTrue(imported.samefile(run.ROOT / "src-tauri/src/optimization/impact.rs"))

    def test_reject_other_changes_before_reading_blob(self):
        path = f"scripts/verification/regressions/{next(iter(run.PINS))}.rs"
        change = f":000000 100644 {'0' * 40} {'a' * 40} A\t{path}\n"
        other = change.replace(path, "build.rs")
        for diff in (change + other, change.replace("100644", "100755"), other):
            with (
                self.subTest(diff=diff),
                tempfile.TemporaryDirectory() as directory,
                patch.object(run, "git", return_value=diff.encode()) as git,
            ):
                with self.assertRaisesRegex(ValueError, "must add only"):
                    run.materialize(Path(directory))
                git.assert_called_once()

    def test_plan_needs_no_rust_and_does_not_claim_a_pass(self):
        with (
            patch.object(run, "HERE", self.sources),
            patch.object(sys, "argv", ["run.py", "--plan"]),
            patch("shutil.which", return_value=None),
            patch("subprocess.run") as calls,
        ):
            run.main()
            calls.assert_not_called()
        self.assertIn("No Rust tests ran", self.output.getvalue())

    def test_one_shared_build_then_serial_targets(self):
        def simulate(command, *, cwd, **options):
            if "cargo" in command:
                self.assertTrue({"--offline", "--locked", "-j1", "--no-run"} <= set(command))
                self.assertEqual(command[command.index("--test") + 1], "*")
                self.assertEqual(options["env"]["RUSTUP_AUTO_INSTALL"], "0")
                self.assertTrue((cwd / "Cargo.lock").is_file())
                lines = [artifact(cwd, name) for name in reversed(run.EXPECTED)]
                lines.append('{"reason":"build-finished","success":true}')
                return subprocess.CompletedProcess(command, 0, "\n".join(lines))
            self.assertIn("--test-threads=1", command)
            self.assertEqual(command[command.index("--skip") + 1], "::")
            binary = next(arg for arg in command if isinstance(arg, Path))
            name = binary.name.removesuffix("-abc")
            cases = "".join(f"test {case} ... ok\n" for case in sorted(run.EXPECTED[name]))
            return subprocess.CompletedProcess(command, 0, cases)

        with (
            patch.object(run, "HERE", self.sources),
            patch.object(sys, "argv", ["run.py"]),
            patch("shutil.which", return_value="tool"),
            patch("subprocess.run", side_effect=simulate) as calls,
        ):
            run.main()
        self.assertEqual(calls.call_count, 7)
        self.assertIn("Passed 11 regressions across 6 targets", self.output.getvalue())
        self.assertFalse(calls.call_args.kwargs["cwd"].exists())

    def test_missing_tools_stop_before_build(self):
        with (
            patch.object(run, "HERE", self.sources),
            patch.object(sys, "argv", ["run.py"]),
            patch("shutil.which", return_value=None),
            patch("subprocess.run") as calls,
        ):
            with self.assertRaisesRegex(ValueError, "missing tools: cargo, rustc"):
                run.main()
            calls.assert_not_called()

    def test_build_failures_and_incomplete_artifacts(self):
        target = artifact(self.root, "one")
        for code, output, error in [
            (101, target, "Cargo build failed"),
            (124, "", "timed out"),
            (0, target, "target mismatch.*two"),
            (0, target + "\n" + target, "expected one test executable"),
            (0, artifact(self.root / "outside", "one"), "unexpected test executable"),
        ]:
            with self.subTest(error=error), patch("subprocess.run") as invoke:
                invoke.return_value = subprocess.CompletedProcess([], code, output)
                with self.assertRaisesRegex(ValueError, error):
                    run.build(self.root, {"one": None, "two": None})

    def test_zero_ignored_imported_partial_and_failing_tests(self):
        one = "test impact_2_build_and_dev_paths_propagate_to_the_consumer ... ok\n"
        for code, output, error in [
            (0, "running 0 tests\n", "zero passing"),
            (0, "test ignored ... ignored\n", "zero passing"),
            (0, "test impact::tests::example ... ok\n", "zero passing"),
            (0, one, "missing passing tests: impact_2_target_conditions"),
            (101, one, "impact_2.rs failed"),
            (124, "", "impact_2.rs timed out"),
        ]:
            with self.subTest(output=output), patch("subprocess.run") as invoke:
                invoke.return_value = subprocess.CompletedProcess([], code, output)
                with self.assertRaisesRegex(ValueError, error):
                    run.run_target(self.root, "impact_2", self.root / "binary")
