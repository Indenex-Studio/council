"""The supervisors of scripts/startup-packaging-check.py, with small programs in place of Council, and what that check may
change for a rehearsal of the updater."""
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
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

    def test_the_desktop_stays_for_what_the_app_starts_after_itself(self):
        app = self.dir / "council"
        app.write_text(f"#!{sys.executable}\nimport os, subprocess, sys\n"
                       "new = subprocess.Popen(['/bin/sleep', '60'], start_new_session=True)\n"
                       "open(os.path.join(os.path.dirname(sys.argv[0]), 'new'), 'w').write(str(new.pid))\nsys.exit(7)\n")
        app.chmod(0o755)
        holder = subprocess.Popen([sys.executable, "-B", str(CHECK), "--hold", str(app), str(self.dir)], cwd=self.dir)
        self.addCleanup(holder.kill)
        end = time.monotonic() + 30
        while not (self.dir / "code").exists() and time.monotonic() < end:
            time.sleep(0.05)
        self.assertEqual((self.dir / "code").read_text(), "7")
        new = int((self.dir / "new").read_text())
        os.kill(new, 0)  # still there
        self.assertIsNone(holder.poll())
        (self.dir / "stop").touch()
        self.assertEqual(holder.wait(30), 0)
        with self.assertRaises(ProcessLookupError):
            os.kill(new, 0)

    def test_no_command_is_built_from_text(self):
        text = CHECK.read_text()
        for shell in ("bash", "shell=", "os.system", "worktree\"", "proof.ROOT / \"src-tauri"):
            self.assertNotIn(shell, text)


class WhatIsTrusted(unittest.TestCase):
    """The rehearsal signs with a key of its own. What ships must know the project's alone, and have no way to another."""
    PUBLIC = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDRERjM0QzdBNjZEMTUyODIKUldTQ1V0Rm1la3p6VFZsY09hNFdUZHFVV1Y3Zm9WSHlkUGVCc1orL21jc2xPZHFWRXVFYVk2V3kK"

    def test_a_shipped_build_has_one_key_and_one_address(self):
        config = json.loads((ROOT / "src-tauri/tauri.conf.json").read_text())
        self.assertEqual(config["plugins"]["updater"], {
            "pubkey": self.PUBLIC, "endpoints": ["https://github.com/Indenex/council/releases/latest/download/latest.json"]})
        self.assertEqual([p.name for p in (ROOT / "src-tauri").glob("[Tt]auri*.conf*")], ["tauri.conf.json"])
        for source in (ROOT / "src-tauri/src").rglob("*.rs"):
            self.assertNotRegex(source.read_text(), r"updater_builder|\.pubkey\(|\.endpoints\(|dangerous_(accept|insecure)|TAURI_CONFIG", source.name)
        self.assertNotRegex((ROOT / "src-tauri/build.rs").read_text(), r"pubkey|updater|TAURI_CONFIG")
        for workflow in (ROOT / ".github").rglob("*.yml"):
            self.assertNotRegex(workflow.read_text(), r"tauri build[^\n]*(--config|-c )|TAURI_CONFIG", workflow.name)

    def test_the_rehearsal_changes_only_the_key_the_address_and_the_version(self):
        spec = importlib.util.spec_from_file_location("startup_packaging_check", CHECK)
        check = importlib.util.module_from_spec(spec)
        sys.path.insert(0, str(CHECK.parent))
        self.addCleanup(sys.path.remove, str(CHECK.parent))
        spec.loader.exec_module(check)
        names = ("src-tauri/tauri.conf.json", "src-tauri/Cargo.toml", "src-tauri/src/shortcut/mod.rs", *(f"scripts/{n}" for n in NAMES))
        with tempfile.TemporaryDirectory(prefix="council-trust-") as folder:
            tree = Path(folder)
            for name in names:
                (tree / name).parent.mkdir(parents=True, exist_ok=True)
                (tree / name).write_bytes((ROOT / name).read_bytes())
            self.assertFalse(check.prepare(tree, "a key", "https://127.0.0.1:1/latest.json", "98.7.6"))
            for name in names[2:]:
                self.assertEqual((tree / name).read_bytes(), (ROOT / name).read_bytes())
            given, want = (json.loads((t / names[0]).read_text()) for t in (tree, ROOT))
            want["plugins"]["updater"] |= {"pubkey": "a key", "endpoints": ["https://127.0.0.1:1/latest.json"]}
            self.assertEqual(given, {**want, "version": "98.7.6"})
            self.assertEqual((tree / names[1]).read_text(), re.sub(r'\nversion = "[^"]+"', '\nversion = "98.7.6"', (ROOT / names[1]).read_text(), count=1))


if __name__ == "__main__":
    unittest.main()
