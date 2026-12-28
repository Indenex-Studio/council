"""The supervisor of scripts/startup-packaging-check.py, with small programs in place of Council."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

CHECK = Path(__file__).resolve().parents[1] / "startup-packaging-check.py"
NAMES = ("council-launcher.py", "council-startup-dialog.py")
APP = """#!{python}
import fcntl, os, pathlib, struct, sys, time
here = pathlib.Path(sys.argv[0]).parent
(here / "started").write_text(repr(sys.argv))
db = open(here / "council.db", "ab")
def lock(): fcntl.fcntl(db, fcntl.F_SETLK, struct.pack("hhqqi", fcntl.F_WRLCK, os.SEEK_SET, 0x40000000, 512, 0))
def scripts():
    for n in {names}: (here / n).write_text("new")
{body}
"""


class Supervisor(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="council-supervise-")
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name) / "a b $(touch hacked)"
        self.dir.mkdir()

    def supervise(self, body, wait="1.5"):
        app = self.dir / "council"
        app.write_text(APP.format(python=sys.executable, names=NAMES, body=body))
        app.chmod(0o755)
        return subprocess.run([sys.executable, "-B", str(CHECK), "--supervise", str(app), str(self.dir / "council.db"), wait],
                              cwd=self.dir, capture_output=True, text=True, timeout=30)

    def test_each_start_must_show_itself(self):
        done = self.supervise("lock(); scripts(); time.sleep(60)", wait="20")
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual((self.dir / "started").read_text(), repr([str(self.dir / "council")]))
        self.assertFalse((self.dir / "hacked").exists())
        # What that start left behind isn't readiness of the next one.
        self.assertIn("earlier start", self.supervise("lock(); time.sleep(60)").stdout)
        for n in NAMES:
            (self.dir / n).write_text("# from an older version\n")
        for body in ("time.sleep(60)", "lock(); time.sleep(60)"):
            done = self.supervise(body)
            self.assertEqual(done.returncode, 1)
            self.assertIn("wasn't ready in time", done.stdout)
        done = self.supervise("scripts(); time.sleep(60)")
        self.assertIn("wasn't ready in time", done.stdout)

    def test_an_app_that_ends_is_a_failure(self):
        self.assertIn("code 3 before", self.supervise("sys.exit(3)", wait="20").stdout)
        done = self.supervise("lock(); scripts(); time.sleep(1); sys.exit(0)", wait="20")
        self.assertEqual(done.returncode, 1)
        self.assertIn("code 0 after", done.stdout)

    def test_no_command_is_built_from_text(self):
        text = CHECK.read_text()
        for shell in ("bash", "shell=", "os.system", "worktree\"", "proof.ROOT / \"src-tauri"):
            self.assertNotIn(shell, text)


if __name__ == "__main__":
    unittest.main()
