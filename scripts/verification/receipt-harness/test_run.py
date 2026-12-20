"""Bounded runner fixtures. No Rust compiler, project checkout or network required."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import run


def blob(data):
    return hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()


def tests(names):
    return "".join(f"    #[test]\n    fn {name}() {{}}\n" for name in names).encode()


class RunnerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        scratch = run.SCRATCH if run.SCRATCH.is_dir() else "/dev/shm"
        cls.root = Path(cls.enterClassContext(tempfile.TemporaryDirectory(dir=scratch)))
        cls.repo = cls.root / "objects"
        cls.repo.mkdir()
        cls.scratch = cls.root / "scratch"
        cls.scratch.mkdir()

        def git(*args):
            return subprocess.check_output(
                ["git", *args], cwd=cls.repo, timeout=5,
                env={"PATH": os.environ["PATH"], "GIT_ALLOW_PROTOCOL": ""},
            ).decode().strip()

        git("init", "--quiet", "--template=")
        modules = cls.repo / "src-tauri/src/optimization"
        modules.mkdir(parents=True)
        files = {
            "execution": tests(["controlled_exit_produces_v1_and_private_t202_fields"]
                               + [f"exit_{i}" for i in range(8)]),
            "cloud_review": tests([f"review_{i}" for i in range(13)]),
            "evidence": b"// evaluator placeholder\n",
        }
        for name, data in files.items():
            (modules / f"{name}.rs").write_bytes(data)
        cls.lock = "".join(
            f'[[package]]\nname = "dep{i}"\nversion = "1"\nsource = "registry+fixture"\n'
            f'checksum = "{i:064x}"\n' for i in range(36)
        ).encode()
        (cls.repo / "src-tauri/Cargo.lock").write_bytes(cls.lock)
        git("add", "src-tauri")
        tree = git("write-tree")
        cls.pins = {key: (tree, blob(data)) for key, data in files.items()}
        # Reading the mutable file instead of the tree must break the positive fixture.
        (modules / "execution.rs").write_text("unused working copy")

    def setUp(self):
        self.enterContext(patch.object(run, "PINS", self.pins.copy()))
        self.enterContext(patch.object(run, "LOCK", blob(self.lock)))
        self.enterContext(patch.object(run, "tool_environment", return_value={}))
        self.real_command = run.command
        self.enterContext(patch.object(run, "command", side_effect=self.fixture))
        self.case = "complete"
        self.launches = 0

    def fixture(self, args, cwd, env, timeout, *, testing=False):
        if args[0] == "git":
            self.assertIn("--no-lazy-fetch", args)
            self.assertEqual(env["GIT_ALLOW_PROTOCOL"], "")
            return self.real_command(args, cwd, env, timeout)
        if testing:
            self.launches += 1
            self.assertEqual(timeout, 30)
            self.assertIn("--exact", args)
            names = [arg for arg in args if "::" in arg]
            self.assertEqual(len(names), 25)
            self.assertEqual(sum("::handoff::" in name for name in names), 3)
            if self.case == "duplicate":
                names[-1] = names[0]
            if self.case == "zero":
                names = []
            n = len(names)
            output = f"\nrunning {n} tests\n"
            output += "".join(f"test {name} ... ok\n" for name in names)
            output += (f"\ntest result: ok. {n} passed; 0 failed; 0 ignored; 0 measured; "
                       f"{52 - n} filtered out; finished in 0.01s\n")
            if self.case == "failed":
                output = output.replace("... ok", "... FAILED", 1)
            if self.case == "timeout":
                raise run.Stop("timeout", "fixture timed out")
            code = 101 if self.case == "nonzero" else 0
            return subprocess.CompletedProcess(args, code, output.encode(), b"")

        self.assertEqual(args[0], "cargo")
        self.assertTrue("--offline" in args or "--frozen" in args)
        if args[1] == "update":
            lock = cwd / "Cargo.lock"
            self.assertEqual(lock.read_bytes(), self.lock)
            reduced = self.lock + b'[[package]]\nname = "receipt_harness"\nversion = "0.0.0"\n'
            if self.case == "drift":
                reduced = reduced.replace(b'version = "1"', b'version = "2"', 1)
            lock.write_bytes(reduced)
        elif args[1] == "metadata":
            if self.case == "cache":
                return subprocess.CompletedProcess(args, 101, b"", b"offline cache missing")
        else:
            self.assertEqual(args[1], "test")
            self.assertIn("--no-run", args)
            self.assertEqual((cwd / "execution.rs").read_text().count('include!("handoff.rs")'), 1)
            if self.case == "compile":
                return subprocess.CompletedProcess(args, 101, b"", b"synthetic compiler error")
            binary = cwd / "target/fixture"
            binary.parent.mkdir()
            binary.touch()
            event = {"reason": "compiler-artifact", "target": {"name": "receipt_harness"},
                     "profile": {"test": True}, "executable": str(binary)}
            return subprocess.CompletedProcess(args, 0, json.dumps(event).encode(), b"")
        return subprocess.CompletedProcess(args, 0, b"", b"")

    def check_result(self, status, launches):
        report = run.run(self.repo, self.scratch)
        self.assertEqual(report["status"], status, report)
        self.assertEqual(self.launches, launches)
        self.assertGreaterEqual(report["preparation_seconds"], 0)
        self.assertEqual(report["execution_seconds"] is None, launches == 0)
        self.assertEqual("counts" in report, status == "passed")
        self.assertEqual(list(self.scratch.iterdir()), [])

    def test_complete(self):
        self.check_result("passed", 1)

    def test_fail_closed(self):
        for case in ("zero", "failed", "nonzero", "duplicate", "timeout"):
            with self.subTest(case=case):
                self.case = case
                self.launches = 0
                self.check_result("timeout" if case == "timeout" else "tests_failed", 1)

    def test_failed_preparation(self):
        for case, status in [("cache", "missing_input"), ("drift", "invalid_input"),
                             ("compile", "build_failed")]:
            with self.subTest(case=case):
                self.case = case
                self.check_result(status, 0)

    def test_missing_blob(self):
        run.PINS["execution"] = ("0" * 40, self.pins["execution"][1])
        self.check_result("missing_input", 0)

    def test_wrong_blob(self):
        run.PINS["execution"] = (self.pins["execution"][0], "0" * 40)
        self.check_result("invalid_input", 0)


class ProcessTests(unittest.TestCase):
    def test_empty_output_from_real_process(self):
        for program in ("/usr/bin/true", "/usr/bin/false"):
            with self.subTest(program=program):
                result = run.command([program], Path.cwd(), {}, 2, testing=True)
                with self.assertRaises(run.Stop) as caught:
                    run.verify_run(result, {f"case{i}" for i in range(25)})
                self.assertEqual(caught.exception.status, "tests_failed")

    def test_deadline(self):
        with self.assertRaises(run.Stop) as caught:
            run.command(["/usr/bin/sleep", "1"], Path.cwd(), {}, 0.05, testing=True)
        self.assertEqual(caught.exception.status, "timeout")

    def test_missing_tools(self):
        with patch("shutil.which", return_value=None), self.assertRaises(run.Stop) as caught:
            run.tool_environment(Path.cwd())
        self.assertEqual(caught.exception.status, "missing_tool")
        self.assertIn("rustc", str(caught.exception))


if __name__ == "__main__":
    unittest.main()
