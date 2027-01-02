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
        self.assertInstalled(self.install(box="other"))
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
        native = entry(self.app)
        for text in (entry(launcher), entry(f"distrobox enter -r -- {self.app}"), entry(f"distrobox enter a b -- {self.app}"),
                     native.replace("Name=Council", "Name=Mine"), entry("firefox"), self.desktop.read_text() + "X-Mine=1\n"):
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

    def test_an_unsigned_edge_build_is_never_installed_or_started(self):
        for had_one in (False, True):
            if had_one:
                self.assertInstalled(self.install())
                before = self.app.read_text()
            self.publish(APP + f"# {KNOWS} edge\n")
            (self.release / "council-linux-x86_64.sig").unlink()
            done = self.install("edge")
            self.assertNotEqual(done.returncode, 0)
            self.assertIn("isn't signed", done.stderr)
            self.assertEqual(self.started(), [])
            self.assertEqual([p.name for p in self.app.parent.iterdir()], ["council"] if had_one else [])
            if had_one:
                self.assertEqual(self.app.read_text(), before)
            else:
                self.publish(APP + f"# {KNOWS}\n")

    def test_a_failed_shortcut_step_brings_the_old_council_back(self):
        failing = APP + f"# {KNOWS}\nexit 1\n"
        appimage = self.appimage()
        self.publish(failing)
        done = self.install()  # with nothing there before
        self.assertEqual(done.returncode, 1)
        self.assertEqual(list(self.app.parent.iterdir()), [])
        self.assertTrue(appimage.exists())
        self.publish(APP)
        self.assertInstalled(self.install("v0.1.69"))
        appimage = self.appimage()
        icon = self.home / ".local/share/icons/hicolor/128x128/apps/council.png"
        (self.release / "council.png").write_bytes(b"new png")
        app, text = self.app.stat(), self.desktop.read_text()
        for ending in ("exit 1", "kill -9 $$", "kill -TERM $PPID; sleep 1"):
            self.publish(APP + f"# {KNOWS}\n{ending}\n")
            done = self.install()
            self.assertNotEqual(done.returncode, 0, ending)
            self.assertIn("is back", done.stderr)
            self.assertEqual(self.started(), ["council shortcut --box claude"])
            now = self.app.stat()
            self.assertEqual((now.st_mode, now.st_nlink), (app.st_mode, 1))
            self.assertEqual(self.app.read_text(), APP)
            self.assertEqual([p.name for p in self.app.parent.iterdir()], ["council"])
            self.assertEqual(list(self.desktop.parent.glob(".council*")), [])
            self.assertEqual(self.desktop.read_text(), text)
            self.assertEqual(icon.read_bytes(), b"png")
            self.assertTrue(appimage.exists())

    def test_a_menu_folder_that_can_t_be_written_brings_the_old_council_back(self):
        self.publish(APP)
        self.assertInstalled(self.install())
        # root may write everywhere, so the last step itself is what fails.
        self.program("mv", '#!/bin/bash\n[ "${@: -1}" != "$HOME/.local/share/applications/council.desktop" ] || exit 1\nexec /usr/bin/mv "$@"\n')
        text = self.desktop.read_text()
        self.publish(APP + "# other\n")
        done = self.install(box="other")
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(self.app.read_text(), APP)
        self.assertEqual(self.desktop.read_text(), text)

    def appimage(self):
        there = self.home / "Applications/Council.AppImage"
        there.parent.mkdir(exist_ok=True)
        there.write_text("appimage")
        return there

    def test_an_appimage_s_entry_is_replaced_and_the_file_stays(self):
        self.home = self.root / "a b"  # the entry had no quotes
        self.home.mkdir()
        appimage = self.appimage()
        self.publish(APP)
        self.desktop.parent.mkdir(parents=True)
        self.desktop.write_text(entry(appimage))
        # Something of the user's may start it in a way no search finds.
        (self.home / "bin").mkdir()
        (self.home / "bin/council-old").symlink_to(appimage)
        done = self.install()
        self.assertInstalled(done)
        self.assertEqual(self.desktop.read_text(), entry(f'distrobox enter claude -- "{self.app}"'))
        self.assertEqual((self.home / "bin/council-old").read_text(), "appimage")
        self.assertIn("is still there", done.stdout)
        mine = entry(appimage).replace("AppImage", "App*") + "X-Mine=1\n"
        self.desktop.write_text(mine)
        self.assertInstalled(self.install())
        self.assertEqual(self.desktop.read_text(), mine)
        self.assertTrue(appimage.exists())

    def test_every_stock_entry_is_recognised_by_an_older_version(self):
        self.publish(APP)
        self.home = self.root / "a b"
        self.home.mkdir()
        self.desktop.parent.mkdir(parents=True)
        new = entry(f'distrobox enter dev.box -- "{self.app}"')
        for old in (f"distrobox enter claude -- {self.app}",  # v0.1.3 to v0.1.69
                    f'distrobox enter claude -- "{self.app}"', self.app, f'"{self.app}"'):
            self.desktop.write_text(entry(old))
            self.assertInstalled(self.install("v0.1.69", box="dev.box"))
            self.assertEqual(self.desktop.read_text(), new, old)

    def launcher_entry(self, box="claude"):
        # The same text as in src-tauri/src/shortcut/tests.rs.
        return entry(f"/usr/bin/python3 {self.app}-launcher.py --box {box} --app {self.app}") + "Actions=direct;\n\n" \
            f"[Desktop Action direct]\nName=Open without startup checks\nExec=distrobox enter {box} -- {self.app}\n"

    def test_an_older_version_goes_back_to_the_direct_entry(self):
        """Whatever state the launcher is in: nothing looks after it any more."""
        self.publish(APP)
        self.desktop.parent.mkdir(parents=True)
        self.app.parent.mkdir(parents=True)
        launcher = Path(f"{self.app}-launcher.py")
        for content in ("", "#!/usr/bin/env python3\n", None):
            launcher.unlink(missing_ok=True)
            if content is not None:
                launcher.write_text(content)
            self.desktop.write_text(self.launcher_entry())
            self.assertEqual(self.install("v0.1.69", box="other").returncode, 0)
            self.assertEqual(self.desktop.read_text(), entry(f"distrobox enter other -- {self.app}"))

    def test_a_failure_after_the_entry_was_written_brings_everything_back(self):
        """A new version that writes its scripts and entry and then fails."""
        (self.root / "new").write_text(self.launcher_entry("new"))
        writes = f'''cd "${{0%/*}}"; echo new > council-launcher.py; echo new > council-startup-dialog.py
cp "{self.root}/new" "{self.desktop}.tmp"; mv "{self.desktop}.tmp" "{self.desktop}"
'''
        bad = APP + f"# {KNOWS}\n{writes}exit 1\n"
        pair = [self.app.with_name(n) for n in ("council-launcher.py", "council-startup-dialog.py")]
        # Nothing there before: nothing after.
        self.publish(bad)
        self.assertNotEqual(self.install().returncode, 0)
        self.assertEqual(list(self.app.parent.iterdir()) + list(self.desktop.parent.glob("*council*")), [])
        # v0.1.69, then a version with the launcher.
        self.publish(APP)
        self.assertInstalled(self.install())
        for step in range(2):
            if step:
                for p in pair:
                    p.write_text("old")
                    p.chmod(0o755)
                self.desktop.write_text(self.launcher_entry())
            for ending in ("exit 1", "kill -9 $$", "kill -TERM $PPID; sleep 1"):
                self.publish(APP + f"# {KNOWS}\n{writes}{ending}\n")
                files = [self.app, self.desktop, *(pair if step else [])]
                before = [(p.read_text(), p.stat().st_mode, p.stat().st_nlink) for p in files]
                done = self.install()
                self.assertNotEqual(done.returncode, 0)
                self.assertIn("is back", done.stderr)
                self.assertEqual([(p.read_text(), p.stat().st_mode, p.stat().st_nlink) for p in files], before)
                self.assertEqual(sorted(p.name for p in self.app.parent.iterdir()), sorted(p.name for p in files if p != self.desktop))
                self.assertEqual(list(self.desktop.parent.glob(".council*")), [])
        # A link of the user's comes back as a link.
        kept = self.root / "dotfile"
        self.desktop.rename(kept)
        self.desktop.symlink_to(kept)
        self.assertNotEqual(self.install().returncode, 0)
        self.assertEqual(self.desktop.readlink(), kept)

    def test_the_other_name_of_the_home_folder_is_known(self):
        """/home is a link to /var/home on Bazzite."""
        self.publish(APP)
        names = [self.root / "home/user", self.root / "var/home/user"]
        self.home.rmdir()
        names[1].mkdir(parents=True)
        (self.root / "home").symlink_to("var/home")
        for self.home in names:
            self.desktop.parent.mkdir(parents=True, exist_ok=True)
            for other in names:
                app = other / ".local/share/council/app/council"
                for old in (f"distrobox enter claude -- {app}", app, other / "Applications/Council.AppImage"):
                    self.desktop.write_text(entry(old))
                    self.assertInstalled(self.install(box="new"))
                    self.assertEqual(self.desktop.read_text(), entry(f"distrobox enter new -- {self.app}"))

    def test_another_folder_with_that_name_is_not_this_one(self):
        self.publish(APP)
        self.home.rmdir()
        self.home = self.root / "home/user"
        (self.root / "var/home/user").mkdir(parents=True)
        self.desktop.parent.mkdir(parents=True)
        other = entry(f"distrobox enter claude -- {self.root}/var/home/user/.local/share/council/app/council")
        self.desktop.write_text(other)
        self.assertInstalled(self.install())
        self.assertEqual(self.desktop.read_text(), other)

    def test_a_hard_linked_or_locked_entry_stays(self):
        self.publish(APP)
        self.install()
        text = self.desktop.read_text()
        twin = self.root / "dotfile"
        twin.hardlink_to(self.desktop)
        self.assertIn("Kept the menu entry", self.install(box="other").stdout)
        self.assertEqual(twin.stat().st_ino, self.desktop.stat().st_ino)
        self.assertEqual(twin.read_text(), text)
        twin.unlink()
        self.desktop.chmod(0o444)
        self.assertIn("Kept the menu entry", self.install(box="other").stdout)
        self.assertEqual(self.desktop.read_text(), text)

    def test_a_box_name_is_checked_first(self):
        for bad in ("-r", "a b", "a;b", "a/b", "$(id)", "a\nb", "é"):
            done = self.install(box=bad)
            self.assertEqual(done.returncode, 1, bad)
            self.assertEqual(self.log.read_text(), "")
            self.assertEqual(list(self.home.iterdir()), [])

    def test_the_scripts_trust_the_app_s_key(self):
        config = json.loads((SCRIPTS.parent / "src-tauri/tauri.conf.json").read_text())
        key = base64.b64decode(config["plugins"]["updater"]["pubkey"]).decode().splitlines()[1]
        shared = [re.search(r"^verify\(\).*?^replaceable\(\)[^\n]*", (SCRIPTS / n).read_text(), re.M | re.S)[0]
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

    def test_a_device_s_entry_is_never_half_written(self):
        """What an interrupted write leaves: no entry, and the next run makes it."""
        self.program("chmod", '#!/bin/bash\ncase "${@: -1}" in */applications/.council.*) kill -9 $PPID ;; esac\nexec /usr/bin/chmod "$@"\n')
        self.device()
        self.assertFalse(self.desktop.exists())
        (self.bin / "chmod").unlink()
        self.assertIn("4/5", self.device().stdout)
        whole = entry(self.app)
        self.assertEqual(self.desktop.read_text(), whole)

    def test_a_device_repairs_what_older_setups_left(self):
        for name in ("home", "a b"):
            self.home = self.root / name
            self.desktop.parent.mkdir(parents=True)
            plain = entry(self.app)
            whole = plain if name == "home" else entry(f'"{self.app}"')
            broken = [plain[:n] for n in (0, 7, 60, plain.index("Exec=") + 8)] + [whole[:whole.index("Exec=") + 9], plain]
            for text in broken:
                self.desktop.write_text(text)
                self.assertIn("4/5", self.device().stdout)
                self.assertEqual(self.desktop.read_text(), whole, text)
                self.assertEqual([p.name for p in self.desktop.parent.iterdir()], ["council.desktop"])
            # The user's: something else, or a whole entry with a line taken out.
            for text in ("[Desktop Entry]\nHidden=true\n", "x", whole.replace("StartupWMClass=council\n", "")):
                self.desktop.write_text(text)
                self.device()
                self.assertEqual(self.desktop.read_text(), text)

    def test_a_device_refuses_a_tampered_download(self):
        self.publish(APP + "# tampered\n", signed=APP)
        done = self.device()
        self.assertNotEqual(done.returncode, 0)
        self.assertNotIn("4/5", done.stdout)
        self.assertFalse(self.app.exists())
        self.assertFalse(self.desktop.exists())
