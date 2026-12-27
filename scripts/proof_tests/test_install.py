"""scripts/install.sh and scripts/setup-device.sh against stand-ins for every program that could reach the
internet, a container or the system. Each run has its own empty home folder."""
import base64
import hashlib
import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parents[1]
KEY_ID = b"\xb1COUNCIL"[:8]
KNOWS = "council-shortcut-v1"
HEAD = "[Desktop Entry]\nType=Application\nName=Council\nComment=Claude and ChatGPT together, locally\n"
TAIL = "Icon=council\nTerminal=false\nCategories=Utility;Development;\nStartupWMClass=council\n"

GH = """#!/bin/bash
echo "gh $*" >> "$LOG"
while [ $# -gt 0 ]; do [ "$1" = --dir ] && out="$2"; shift; done
cp "$RELEASE"/* "$out"
"""
CURL = """#!/bin/bash
echo "curl $*" >> "$LOG"
for a; do case "$last" in -o) out="$a" ;; esac; last="$a"; done
mkdir -p "$(dirname "$out")"; cp "$RELEASE/$(basename "$last")" "$out"
"""
# A Council that says how it was started instead of opening a window.
APP = """#!/bin/bash
echo "council $*" >> "$LOG"
[ "$1" != node ] || echo '{"ok": true, "version": "9.9.9"}'
"""


def openssl(*args, **kwargs):
    return subprocess.run(["openssl", *args], check=True, capture_output=True, **kwargs).stdout


def entry(exec_line):
    return f"{HEAD}Exec={exec_line}\n{TAIL}"


class Installers(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="council-install-")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.home = self.root / "home"
        self.release = self.root / "release"
        self.bin = self.root / "bin"
        for d in (self.home, self.release, self.bin):
            d.mkdir()
        self.log = self.root / "log"
        self.private = self.root / "key.pem"
        openssl("genpkey", "-algorithm", "ed25519", "-out", str(self.private))
        public = openssl("pkey", "-in", str(self.private), "-pubout", "-outform", "DER")[-32:]
        self.key = base64.b64encode(b"Ed" + KEY_ID + public).decode()
        self.program("gh", GH)
        self.program("curl", CURL)
        self.publish(APP + f"# {KNOWS}\n")
        (self.release / "council.png").write_bytes(b"png")

    def program(self, name, text):
        (self.bin / name).write_text(text)
        (self.bin / name).chmod(0o755)

    def publish(self, app, signed=None):
        """The release holds `app`, with a signature for `signed`."""
        (self.release / "council-linux-x86_64").write_text(app)
        digest = self.root / "digest"
        digest.write_bytes(hashlib.blake2b((signed or app).encode()).digest())
        raw = openssl("pkeyutl", "-sign", "-inkey", str(self.private), "-rawin", "-in", str(digest))
        text = f"untrusted comment: x\n{base64.b64encode(b'ED' + KEY_ID + raw).decode()}\ntrusted comment: x\nx\n"
        (self.release / "council-linux-x86_64.sig").write_bytes(base64.b64encode(text.encode()))

    def run_script(self, name, *args, **env):
        # The same script, trusting this test's key.
        text, n = re.subn(r'local key="[^"]*"', lambda _: f'local key="{self.key}"', (SCRIPTS / name).read_text())
        self.assertEqual(n, 1)
        script = self.root / name
        script.write_text(text)
        self.log.write_text("")
        return subprocess.run(["bash", str(script), *args], capture_output=True, text=True, stdin=subprocess.DEVNULL, timeout=60, env={
            "PATH": f"{self.bin}:/usr/bin:/bin", "HOME": str(self.home), "USER": "tester", "LOG": str(self.log),
            "RELEASE": str(self.release), **env})

    def install(self, *args, box="claude"):
        return self.run_script("install.sh", *args, CONTAINER_ID=box)

    @property
    def app(self):
        return self.home / ".local/share/council/app/council"

    @property
    def desktop(self):
        return self.home / ".local/share/applications/council.desktop"

    def started(self):
        return [line for line in self.log.read_text().splitlines() if line.startswith("council ")]

    def assertInstalled(self, done):
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertEqual(self.app.read_text(), (self.release / "council-linux-x86_64").read_text())
        self.assertEqual([p.name for p in self.app.parent.iterdir()], ["council"])  # no leftovers

    def test_a_new_version_writes_its_own_entry(self):
        self.assertInstalled(self.install())
        self.assertEqual(self.started(), ["council shortcut --box claude"])
        self.assertFalse(self.desktop.exists())  # left to the app, here a stand-in
        self.assertInstalled(self.install("edge", box="other"))
        self.assertEqual(self.started(), ["council shortcut --box other"])

    def test_an_older_version_is_never_started(self):
        self.publish(APP)
        self.assertInstalled(self.install("v0.1.69"))
        self.assertEqual(self.started(), [])
        self.assertEqual(self.desktop.read_text(), entry(f"distrobox enter claude -- {self.app}"))
        self.assertInstalled(self.install("v0.1.69", box="dev.box"))
        self.assertEqual(self.desktop.read_text(), entry(f"distrobox enter dev.box -- {self.app}"))

    def test_an_older_version_keeps_an_entry_it_didn_t_write(self):
        self.publish(APP)
        self.install()
        launcher = f"/usr/bin/python3 {self.app}-launcher.py --box claude --app {self.app}"
        for text in (entry(launcher), entry("firefox"), self.desktop.read_text() + "X-Mine=1\n"):
            self.desktop.write_text(text)
            done = self.install()
            self.assertInstalled(done)
            self.assertIn("Kept the menu entry", done.stdout)
            self.assertEqual(self.desktop.read_text(), text)
        self.desktop.unlink()
        self.desktop.symlink_to(self.root / "gone")
        self.assertInstalled(self.install())
        self.assertTrue(self.desktop.is_symlink())

    def test_odd_home_folder(self):
        self.publish(APP)
        self.home = self.root / """a b"c$d`e\\f%g'é"""
        self.home.mkdir()
        self.assertInstalled(self.install())
        # The same text as in src-tauri/src/shortcut/tests.rs.
        quoted = r'''a b\\"c\\$d\\`e\\\\f%%g'é'''
        self.assertEqual(self.desktop.read_text(),
                         entry(f'distrobox enter claude -- "{self.root}/{quoted}/.local/share/council/app/council"'))
        self.assertInstalled(self.install(box="other"))
        self.assertIn("Exec=distrobox enter other -- ", self.desktop.read_text())

    def test_a_download_that_isn_t_signed_changes_nothing(self):
        self.install()
        before = self.app.read_text()
        self.publish(APP + "# tampered\n", signed=APP)
        for break_it in (lambda: None,
                         lambda: (self.release / "council-linux-x86_64.sig").write_text("bm90aGluZw=="),
                         lambda: (self.release / "council-linux-x86_64.sig").unlink()):
            break_it()
            done = self.install()
            self.assertNotEqual(done.returncode, 0)
            self.assertEqual(self.app.read_text(), before)
            self.assertEqual([p.name for p in self.app.parent.iterdir()], ["council"])
            self.assertEqual(self.started(), [])
        # Edge builds never had a signature.
        done = self.install("edge")
        self.assertInstalled(done)
        self.assertIn("aren't signed", done.stdout)

    def test_the_scripts_trust_the_app_s_key(self):
        config = json.loads((SCRIPTS.parent / "src-tauri/tauri.conf.json").read_text())
        key = base64.b64decode(config["plugins"]["updater"]["pubkey"]).decode().splitlines()[1]
        shared = [re.search(r"^verify\(\).*?^exec_arg\(\).*?^}", (SCRIPTS / n).read_text(), re.M | re.S)[0]
                  for n in ("install.sh", "setup-device.sh")]
        self.assertIn(f'local key="{key}"', shared[0])
        self.assertEqual(shared[0], shared[1])

    def test_the_marker_is_the_one_in_the_app(self):
        self.assertIn(f'const MARKER: &str = "{KNOWS}";', (SCRIPTS.parent / "src-tauri/src/shortcut/mod.rs").read_text())
        self.assertIn(f"grep -qaF {KNOWS} ", (SCRIPTS / "install.sh").read_text())

    def device(self):
        self.program("id", "#!/bin/bash\necho 1000\n")
        self.program("sudo", '#!/bin/bash\necho "sudo $*" >> "$LOG"\n[ "$1" != tee ] || cat > /dev/null\n[ "$1" != chmod ]\n')
        self.program("systemctl", "#!/bin/bash\n")
        self.program("ldconfig", "#!/bin/bash\necho libwebkit2gtk-4.1.so.0 libvulkan.so.1\n")
        self.program("tailscale", """#!/bin/bash\necho '{"BackendState": "Running", "Self": {"DNSName": "laptop."}}'\n""")
        self.program("jq", """#!/usr/bin/env python3
import json, sys
d = json.load(sys.stdin)
q = sys.argv[-1]
print(d.get("ok") or d.get("version") if q in (".ok", ".version") else d["Self"]["DNSName"] if "DNSName" in q else True)
""")
        return self.run_script("setup-device.sh")

    def test_a_native_device_starts_council_directly(self):
        self.home = self.root / "a b"
        self.home.mkdir()
        done = self.device()
        # The stand-in sudo refuses chmod, so the script ends right after the step that matters here.
        self.assertIn("4/5", done.stdout, done.stderr)
        self.assertEqual(self.started(), ["council node"])
        self.assertEqual(self.desktop.read_text(), entry(f'"{self.app}"'))
        self.assertEqual((self.home / ".local/bin/council").resolve(), self.app.resolve())
        self.assertEqual([p.name for p in self.app.parent.iterdir()], ["council"])
        for mine in (entry(f"distrobox enter claude -- {self.app}"), entry("mine")):
            self.desktop.write_text(mine)
            self.assertIn("4/5", self.device().stdout)
            self.assertEqual(self.desktop.read_text(), mine)

    def test_a_device_refuses_a_tampered_download(self):
        self.publish(APP + "# tampered\n", signed=APP)
        done = self.device()
        self.assertNotEqual(done.returncode, 0)
        self.assertNotIn("4/5", done.stdout)
        self.assertFalse(self.app.exists())
        self.assertFalse(self.desktop.exists())
