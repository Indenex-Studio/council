#!/usr/bin/env python3
"""Rehearse the update to the startup launcher with the real app, in a cloud container (docs/startup-packaging.md).

    python3 scripts/startup-packaging-check.py

Exports the commit to a temporary folder, builds it there with the launcher built in, installs it in an empty home folder
that has the menu entry of v0.1.69, opens it, and looks at the entry it leaves. In a commit without the
launcher and dialog, the export gets stand-ins, which only write down how they were started, and the entry is
started the way a desktop does. With the real ones, scripts/startup-regression/ starts it. No container, account or real desktop is involved, and nothing in this checkout is used
or changed. It compiles everything from scratch, which takes about ten minutes and 4 GB.
Exit codes as for scripts/proof.py: 0 passed, 1 failed, 2 can't run here.
"""
import fcntl
import json
import os
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path

sys.dont_write_bytecode = True  # a cache folder here would count as an uncommitted change
import proof  # noqa: E402

OFF = "const SCRIPTS: Option<Scripts> = None;"
ON = """const SCRIPTS: Option<Scripts> = Some(Scripts {
    launcher: include_bytes!("../../../scripts/council-launcher.py"),
    dialog: include_bytes!("../../../scripts/council-startup-dialog.py"),
});"""
STAND_IN = """#!/usr/bin/env python3
# Stand-in for {name}, made by scripts/startup-packaging-check.py. {filler}
import json, sys
json.dump(sys.argv, open(__file__ + ".started", "w"))
"""
NAMES = ("council-launcher.py", "council-startup-dialog.py")
OLD = b"# from an older version\n"


def need(ok, what):
    print(f"{'ok  ' if ok else 'FAIL'} {what}", flush=True)
    if not ok:
        sys.exit(1)


def export(commit, tree):
    """The commit's own files: no worktree, and nothing uncommitted, ignored or built."""
    tree.mkdir()
    packed = tree.with_name("source.tar")
    subprocess.run(["git", "archive", f"--output={packed}", commit], cwd=proof.ROOT, check=True)
    with tarfile.open(packed) as tar:
        tar.extractall(tree, filter="data")
    packed.unlink()


def build(tree):
    """The app of this commit, with the scripts built in. Returns (executable, whether they are stand-ins)."""
    export("HEAD", tree)
    source = tree / "src-tauri/src/shortcut/mod.rs"
    there = [(tree / "scripts" / n).exists() for n in NAMES]
    if any(there) != all(there):
        need(False, "both scripts are in the repository, or neither")
    if not all(there):
        for n in NAMES:
            (tree / "scripts" / n).write_text(STAND_IN.format(name=n, filler="." * 500))
        need(OFF in source.read_text(), "the launcher is off while its scripts are missing")
        source.write_text(source.read_text().replace(OFF, ON))
    target = tree.with_name("target")
    # Without debug information and incremental state, which nothing here uses: less to write.
    env = {**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_INCREMENTAL": "0", "CARGO_PROFILE_DEV_DEBUG": "0"}
    for command in (["npm", "ci", "--no-audit", "--no-fund"], ["npx", "tauri", "build", "--debug", "--no-bundle"]):
        done = subprocess.run(command, cwd=tree, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if done.returncode:
            print(done.stdout.decode(errors="replace")[-4000:])
            need(False, " ".join(command))
    return target / "debug/council", not all(there)


def lock_holder(db):
    """The process that holds Council's lock on its database (docs/startup-packaging.md), else None."""
    try:
        with open(db, "rb") as f:
            ask = struct.pack("hhqqi", fcntl.F_WRLCK, os.SEEK_SET, 0x40000000, 512, 0)
            kind, _, _, _, pid = struct.unpack("hhqqi", fcntl.fcntl(f, fcntl.F_GETLK, ask))
            return None if kind == fcntl.F_UNLCK else pid
    except FileNotFoundError:
        return None


def supervise(app, db, wait="60"):
    """Runs inside the virtual desktop: start the app, see that this very start came up, let its entry settle, stop
    it. The database of an earlier start doesn't count: this process must hold the lock, and must have written the
    launcher pair, which was missing or OLD until now."""
    scripts = [Path(app).with_name(n) for n in NAMES]

    def fail(why):
        print(why)  # apart from what the app and the desktop say, which goes to stderr
        sys.exit(1)

    def written():
        return [s.exists() and s.read_bytes() != OLD for s in scripts]

    if lock_holder(db) or any(written()):
        fail("something of an earlier start is still there")
    child = subprocess.Popen([app], stdout=sys.stderr)
    try:
        end = time.monotonic() + float(wait)
        while not (lock_holder(db) == child.pid and all(written())):
            if child.poll() is not None:
                fail(f"the app ended with code {child.returncode} before it was ready")
            if time.monotonic() > end:
                fail("the app wasn't ready in time")
            time.sleep(0.1)
        time.sleep(2)  # the entry is written right after the scripts
        if child.poll() is not None:
            fail(f"the app ended with code {child.returncode} after it was ready")
    finally:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(15)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


def window(command, auth):
    """proof.window(), with a key file of ours: xvfb-run now and then fails to remove the folder of its own one, and
    then exits with 5 whatever the command did."""
    auth.touch()
    argv = proof.window(command)
    at = argv.index("-a") + 1
    return [*argv[:at], "-f", str(auth), *argv[at:]]


def rehearse(built, stand_ins, tree, home):
    share = home / ".local/share"
    app, entry = share / "council/app/council", share / "applications/council.desktop"
    app.parent.mkdir(parents=True)
    entry.parent.mkdir()
    shutil.copy2(built, app)
    settings = home / "config/council/settings.toml"
    settings.parent.mkdir(parents=True)
    settings.write_text("auto_update = false\n")  # or it would install the last release over itself
    old = "[Desktop Entry]\nType=Application\nName=Council\nComment=Claude and ChatGPT together, locally\n" \
          f"Exec=distrobox enter claude -- {app}\nIcon=council\nTerminal=false\nCategories=Utility;Development;\nStartupWMClass=council\n"
    env = proof.desktop(home)

    def open_app(what):
        """Once, until the entry is settled. Later starts find old scripts to replace, and show themselves that way."""
        for n in NAMES:
            if app.with_name(n).exists():
                app.with_name(n).write_bytes(OLD)
        command = [sys.executable, "-B", __file__, "--supervise", str(app), str(home / "data/council/council.db")]
        done = subprocess.run(window(command, home.with_name("xauthority")), env=env, timeout=150,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
        if done.returncode:
            print(done.stderr[-2000:], done.stdout, sep="\n")
        need(not done.returncode, f"{what}: the app came up and stayed open")

    entry.write_text(old)
    open_app("first start after the update")
    new = entry.read_text()
    need("council-launcher.py" in new and " --box claude --app " in new, "opening the updated app moved the v0.1.69 entry to the launcher")
    need(all((app.with_name(n)).read_bytes() == (tree / "scripts" / n).read_bytes() for n in NAMES), "both scripts are beside the app, unchanged")
    if shutil.which("desktop-file-validate"):
        need(not subprocess.run(["desktop-file-validate", str(entry)], capture_output=True).returncode, "desktop-file-validate accepts the entry")
    open_app("second start")
    need(entry.read_text() == new, "the next start changes nothing")

    # Changed by hand, and it starts the launcher: the scripts are kept up to date, the entry isn't touched.
    mine = new + "X-Mine=1\n"
    entry.write_text(mine)
    open_app("start with an entry changed by hand")
    need(entry.read_text() == mine, "an entry changed by hand stays")
    entry.unlink()
    done = subprocess.run([str(app), "shortcut", "--box", "claude"], env=env, capture_output=True, text=True, timeout=60)
    need(done.returncode == 0 and entry.read_text() == new, "a reinstall writes the same entry")

    if not stand_ins:
        print("     (not started: the real launcher would look for a real container)")
    elif not shutil.which("gio"):
        print("     (not started: gio isn't installed)")
    else:
        subprocess.run(["dbus-run-session", "--", "gio", "launch", str(entry)], env=env, check=True, timeout=60)
        told = app.with_name("council-launcher.py.started")
        for _ in range(50):
            if told.exists() and told.stat().st_size:
                break
            time.sleep(0.1)
        need(told.exists() and json.loads(told.read_text()) == [str(app.with_name("council-launcher.py")), "--box", "claude", "--app", str(app)],
             "starting the entry runs the launcher with --box and --app, the path in one piece")


def refused(built, home):
    """A home folder whose path the launcher doesn't take keeps the direct entry, now with quotes."""
    share = home / ".local/share"
    app, entry = share / "council/app/council", share / "applications/council.desktop"
    app.parent.mkdir(parents=True)
    shutil.copy2(built, app)
    done = subprocess.run([str(app), "shortcut", "--box", "claude"], env=proof.desktop(home), capture_output=True, text=True, timeout=60)
    need(done.returncode == 0 and 'Exec=distrobox enter claude -- "/' in entry.read_text() and "launcher" not in entry.read_text(),
         "an unusual home folder gets the direct entry")
    need(not any(app.with_name(n).exists() for n in NAMES), "and no launcher")


def main():
    why = proof.refuse_reason(os.environ, proof.git("status", "--porcelain"), True, "")
    if why:
        proof.cannot(why)
    with tempfile.TemporaryDirectory(prefix="council-startup-", ignore_cleanup_errors=True) as folder:
        tree = Path(folder) / "tree"
        built, stand_ins = build(tree)
        print(f"Commit {proof.git('rev-parse', 'HEAD')}, with {'stand-in' if stand_ins else 'the real'} launcher scripts")
        rehearse(built, stand_ins, tree, Path(folder) / "home")
        refused(built, Path(folder) / "home of $USER 100%")
    print("Passed.")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--supervise"]:  # started by open_app()
        supervise(*sys.argv[2:])
    else:
        main()
