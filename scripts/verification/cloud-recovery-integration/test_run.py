"""The runner's own safety: it removes only the folder it created, and evidence holds no local text.

    python3 -B -m unittest discover -s scripts/verification/cloud-recovery-integration -p "test_*.py"

Nothing here builds or tests Council. The end-to-end cases stop at the tool check, with a PATH that
has no cargo, and write their results to a temporary evidence folder.
"""
import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("t503_run", HERE / "run.py")
run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(run)


def sentinels(folder):
    """Unrelated things a caller might keep in the folder it passes as --work."""
    (folder / "keep.txt").write_text("caller data")
    (folder / "combined").mkdir()
    (folder / "combined" / "notes.txt").write_text("not a worktree")
    (folder / "target").mkdir()
    (folder / "target" / "cache").write_text("caller cache")
    (folder / "council-t503-run-mine").mkdir()
    (folder / "council-t503-run-mine" / "file").write_text("looks like a run folder, but the caller made it")


def snapshot(folder):
    return sorted((str(p.relative_to(folder)), p.read_text() if p.is_file() else None) for p in folder.rglob("*"))


class PrivateFolder(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="t503-test-")).resolve()
        self.addCleanup(shutil.rmtree, self.tmp, True)

    def test_child_is_new_private_and_inside_work(self):
        work = self.tmp / "work"
        work.mkdir()
        sentinels(work)
        before = snapshot(work)
        first, parent = run.private_child(work)
        second, _ = run.private_child(work)
        self.assertEqual(parent, work)
        self.assertNotEqual(first, second)
        for child in (first, second):
            self.assertEqual(child.parent, work)
            self.assertEqual(child.stat().st_mode & 0o777, 0o700)
            self.assertEqual(list(child.iterdir()), [])
        (first / "logs").mkdir()
        (first / "logs" / "x.log").write_text("private")
        run.remove_private(first, parent)
        run.remove_private(second, parent)
        self.assertEqual(snapshot(work), before)

    def test_a_missing_work_folder_is_created_and_kept(self):
        work = self.tmp / "new" / "work"
        child, parent = run.private_child(work)
        run.remove_private(child, parent)
        self.assertTrue(work.is_dir())
        self.assertEqual(list(work.iterdir()), [])

    def test_a_symbolic_link_is_refused(self):
        real = self.tmp / "real"
        real.mkdir()
        sentinels(real)
        before = snapshot(real)
        link = self.tmp / "link"
        link.symlink_to(real, target_is_directory=True)
        dangling = self.tmp / "dangling"
        dangling.symlink_to(self.tmp / "nowhere")
        for work in (link, dangling):
            with self.assertRaises(SystemExit) as refused:
                run.private_child(work)
            self.assertIn("symbolic link", str(refused.exception))
        self.assertEqual(snapshot(real), before)
        self.assertFalse((self.tmp / "nowhere").exists())
        file = self.tmp / "file"
        file.write_text("x")
        with self.assertRaises(SystemExit):
            run.private_child(file)
        self.assertEqual(file.read_text(), "x")

    def test_only_its_own_folder_is_ever_removed(self):
        work = self.tmp / "work"
        work.mkdir()
        sentinels(work)
        before = snapshot(work)
        child, parent = run.private_child(work)
        outside = self.tmp / "council-t503-run-outside"
        outside.mkdir()
        link = work / "council-t503-run-link"
        link.symlink_to(work / "target", target_is_directory=True)
        for not_ours in (work, work / "target", work / "combined", outside, link, self.tmp, child / ".." / "target"):
            with self.assertRaises(run.Failed, msg=str(not_ours)):
                run.remove_private(not_ours, parent)
        link.unlink()
        # A link inside the run's folder is removed as a link. What it points to stays.
        (child / "to-target").symlink_to(work / "target", target_is_directory=True)
        (child / "to-file").symlink_to(work / "keep.txt")
        run.remove_private(child, parent)
        self.assertFalse(child.exists())
        self.assertEqual(snapshot(work), before)
        self.assertTrue(outside.is_dir())


class OtherWorktrees(unittest.TestCase):
    """A synthetic repository with somebody else's worktree whose folder is away, as on an unmounted
    drive. Its registration must survive this script, however a run ends."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="t503-test-")).resolve()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.repo = self.tmp / "repo"
        self.repo.mkdir()
        self.git("init", "-q", "-b", "main")
        self.git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "base")
        self.base = self.git("rev-parse", "HEAD")
        self.other = self.tmp / "offline" / "theirs"
        self.git("worktree", "add", "-q", "--detach", str(self.other), self.base)
        shutil.move(self.tmp / "offline", self.tmp / "unplugged")
        self.assertIn("prunable", self.registered()[str(self.other)], "the fixture is a registration git would prune")
        self.work = self.tmp / "work"
        self.work.mkdir()
        sentinels(self.work)
        self.before = snapshot(self.work)
        saved = (run.ROOT, run.execute, set(run.CREATED), sys.argv, dict(os.environ))
        def restore():
            run.ROOT, run.execute = saved[0], saved[1]
            run.CREATED.clear(); run.CREATED.update(saved[2])
            sys.argv = saved[3]
            os.environ.clear(); os.environ.update(saved[4])
        self.addCleanup(restore)
        run.ROOT = self.repo
        os.environ["CLAUDE_CODE_REMOTE"] = "true"
        sys.argv = ["run.py", "--work", str(self.work), "--evidence", str(self.tmp / "evidence")]

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.repo, check=True, capture_output=True, text=True).stdout.strip()

    def registered(self):
        """path -> its entry in git's own list of worktrees."""
        entries = self.git("worktree", "list", "--porcelain").split("\n\n")
        return {e.splitlines()[0].removeprefix("worktree "): e for e in entries if e.strip()}

    def check_after(self):
        now = self.registered()
        self.assertIn(str(self.other), now, "the unrelated registration is gone")
        self.assertEqual(sorted(now), sorted([str(self.repo), str(self.other)]), "only the repository and the unrelated worktree are registered")
        self.assertEqual(snapshot(self.work), self.before)
        shutil.move(self.tmp / "unplugged", self.tmp / "offline")
        self.assertEqual(subprocess.run(["git", "rev-parse", "HEAD"], cwd=self.other, capture_output=True, text=True).stdout.strip(),
                         self.base, "the unrelated worktree works again once its folder is back")

    def test_an_early_exit_leaves_the_unrelated_registration(self):
        def execute(args, pins, pins_file, work):
            raise RuntimeError("stopped before any worktree was made")
        run.execute = execute
        with self.assertRaises(RuntimeError):
            run.main()
        self.check_after()

    def test_a_failure_after_the_worktree_was_made_leaves_it_too(self):
        def execute(args, pins, pins_file, work):
            run.add_worktree(work / "combined", self.base)
            self.assertIn(str(work / "combined"), self.registered())
            raise RuntimeError("stopped with a worktree")
        run.execute = execute
        with self.assertRaises(RuntimeError):
            run.main()
        self.check_after()

    def test_a_finished_run_removes_its_own_worktree_only(self):
        seen = {}
        def execute(args, pins, pins_file, work):
            run.add_worktree(work / "combined", self.base)
            run.git("commit", "-q", "--allow-empty", "-m", "work", cwd=work / "combined", env=run.IDENTITY)
            seen["ours"] = str(work / "combined") in self.registered()
            return 0
        run.execute = execute
        self.assertEqual(run.main(), 0)
        self.assertTrue(seen["ours"])
        self.check_after()

    def test_a_worktree_it_did_not_create_is_never_unregistered(self):
        child, parent = run.private_child(self.work)
        # Registered by someone else at the very path the script would use.
        self.git("worktree", "add", "-q", "--detach", str(child / "combined"), self.base)
        run.remove_private(child, parent)
        self.assertIn(str(child / "combined"), self.registered(), "its registration was not this run's to remove")
        self.assertIn(str(self.other), self.registered())

    def test_when_its_own_worktree_cannot_be_unregistered_nothing_else_is_cleaned_up(self):
        import contextlib, io
        made = {}
        def execute(args, pins, pins_file, work):
            run.add_worktree(work / "combined", self.base)
            # Git refuses to remove a locked worktree, also with --force given once.
            self.git("worktree", "lock", str(work / "combined"))
            made["tree"] = str(work / "combined")
            return 0
        run.execute = execute
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            self.assertEqual(run.main(), 0)
        now = self.registered()
        self.assertIn(made["tree"], now, "git did unregister it, so this test shows nothing")
        self.assertIn("could not unregister this run's own worktree", said.getvalue())
        self.assertNotIn(str(self.tmp), said.getvalue(), "the note names no local path")
        self.assertFalse(Path(made["tree"]).parent.exists(), "the run's private folder is removed all the same")
        self.assertEqual(run.CREATED, set(), "and it is not tried again")
        self.assertIn(str(self.other), now, "the unrelated registration is gone")
        self.assertEqual(snapshot(self.work), self.before)

    def test_the_script_never_asks_git_to_prune(self):
        source = (HERE / "run.py").read_text()
        self.assertNotIn('"prune"', source)
        self.assertIn("gc.auto=0", " ".join(run.NO_HOUSEKEEPING))


class Evidence(unittest.TestCase):
    def test_a_tests_source_is_found_by_its_exact_name_only(self):
        text = 'fn one() {\n    ("a", 1);\n}\n\nasync fn one_more() {\n    ("b", 2);\n}\n'
        self.assertEqual(run.test_source(text, "one"), 'fn one() {\n    ("a", 1);\n}')
        self.assertIn('("b",', run.test_source(text, "one_more"))
        self.assertNotIn('("b",', run.test_source(text, "one"))
        self.assertIsNone(run.test_source(text, "on"))
        self.assertIsNone(run.test_source(text + text, "one"), "a name that is there twice is not trusted")

    def test_local_paths_are_scrubbed(self):
        private = Path("/somewhere/council-t503-run-abc")
        text = f"fatal: {private}/combined is bad; {run.ROOT}/src-tauri; {Path.home()}/.config"
        clean = run.scrub(text, [private])
        self.assertEqual(clean, "fatal: <work>/combined is bad; <repo>/src-tauri; <home>/.config")

    def test_a_git_error_keeps_its_text_out_of_the_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            run.GIT_LOG = Path(tmp) / "git.log"
            try:
                with self.assertRaises(run.Failed) as failed:
                    run.git("rev-parse", "--verify", "refs/heads/no-such-branch-secret-name", cwd=tmp)
                self.assertEqual(str(failed.exception), "git rev-parse failed with exit code 128")
                self.assertIn("no-such-branch-secret-name", run.GIT_LOG.read_text())
            finally:
                run.GIT_LOG = None


class EndToEnd(unittest.TestCase):
    """The real script, stopped at its tool check: a failed run cleans up like a passing one."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="t503-test-")).resolve()
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.bin = self.tmp / "bin"
        self.bin.mkdir()
        for tool in ("git", "sh"):
            (self.bin / tool).symlink_to(shutil.which(tool))
        self.env = {"PATH": str(self.bin), "HOME": str(self.tmp), "CLAUDE_CODE_REMOTE": "true"}

    def script(self, *args):
        return subprocess.run([sys.executable, "-B", str(HERE / "run.py"), "--evidence", str(self.tmp / "evidence"), *args],
                              env=self.env, capture_output=True, text=True, cwd=run.ROOT)

    def test_a_failed_run_keeps_everything_in_work_and_leaves_no_folder(self):
        work = self.tmp / "work"
        work.mkdir()
        sentinels(work)
        before = snapshot(work)
        out = self.script("--work", str(work))
        self.assertEqual(out.returncode, 1, out.stderr)
        self.assertEqual(snapshot(work), before)
        result = json.loads((self.tmp / "evidence" / run.DEFAULT_PINS / "result.json").read_text())
        self.assertFalse(result["pass"])
        self.assertIn("cargo", result["missing_tools"])
        self.assertGreater(result["steps_not_run"], 0)
        written = "".join(p.read_text() for p in (self.tmp / "evidence").rglob("*") if p.is_file())
        self.assertNotIn(str(self.tmp), written)
        self.assertNotIn(str(run.ROOT), written)
        self.assertIn("NOT PASSED", written)

    def test_keep_leaves_only_the_runs_own_folder(self):
        work = self.tmp / "work"
        work.mkdir()
        sentinels(work)
        before = snapshot(work)
        out = self.script("--work", str(work), "--keep")
        self.assertEqual(out.returncode, 1, out.stderr)
        kept = [p for p in work.iterdir() if p.name.startswith("council-t503-run-") and p.name != "council-t503-run-mine"]
        self.assertEqual(len(kept), 1)
        self.assertTrue((kept[0] / "logs").is_dir())
        shutil.rmtree(kept[0])
        self.assertEqual(snapshot(work), before)

    def test_a_symbolic_link_stops_the_run_before_anything_is_written(self):
        real = self.tmp / "real"
        real.mkdir()
        sentinels(real)
        before = snapshot(real)
        link = self.tmp / "link"
        link.symlink_to(real, target_is_directory=True)
        out = self.script("--work", str(link))
        self.assertNotEqual(out.returncode, 0)
        self.assertIn("symbolic link", out.stderr)
        self.assertEqual(snapshot(real), before)
        self.assertFalse((self.tmp / "evidence").exists())

    def test_outside_a_cloud_container_nothing_happens(self):
        work = self.tmp / "work"
        self.env.pop("CLAUDE_CODE_REMOTE")
        out = self.script("--work", str(work))
        self.assertNotEqual(out.returncode, 0)
        self.assertFalse(work.exists())
        self.assertFalse((self.tmp / "evidence").exists())


if __name__ == "__main__":
    unittest.main()
