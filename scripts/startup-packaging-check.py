#!/usr/bin/env python3
"""Rehearse the update to the startup launcher with the real app, in a cloud container (docs/startup-packaging.md).

    python3 scripts/startup-packaging-check.py

Builds the commit in a temporary checkout with the launcher built in, installs it in an empty home folder
that has the menu entry of v0.1.69, opens it, and starts the entry it leaves the way a desktop does. While
the real launcher and dialog aren't in the repository, the temporary checkout gets stand-ins, which only
write down how they were started. No container, account or real desktop is involved.
Exit codes as for scripts/proof.py: 0 passed, 1 failed, 2 can't run here.
"""
import json
import os
import shutil
import subprocess
import sys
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


def need(ok, what):
    print(f"{'ok  ' if ok else 'FAIL'} {what}", flush=True)
    if not ok:
        sys.exit(1)


def build(tree):
    """The app of this commit, with the scripts built in. Returns (executable, whether they are stand-ins)."""
    subprocess.run(["git", "worktree", "add", "-q", "--detach", str(tree), "HEAD"], cwd=proof.ROOT, check=True)
    source = tree / "src-tauri/src/shortcut/mod.rs"
    there = [(tree / "scripts" / n).exists() for n in NAMES]
    if any(there) != all(there):
        need(False, "both scripts are in the repository, or neither")
    if not all(there):
        for n in NAMES:
            (tree / "scripts" / n).write_text(STAND_IN.format(name=n, filler="." * 500))
        need(OFF in source.read_text(), "the launcher is off while its scripts are missing")
        source.write_text(source.read_text().replace(OFF, ON))
    (tree / "node_modules").symlink_to(proof.ROOT / "node_modules")
    subprocess.run(["npx", "tauri", "build", "--debug", "--no-bundle"], cwd=tree, check=True, stdout=subprocess.DEVNULL,
                   stderr=subprocess.DEVNULL, env={**os.environ, "CARGO_TARGET_DIR": str(proof.ROOT / "src-tauri/target")})
    return proof.ROOT / "src-tauri/target/debug/council", not all(there)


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

    def open_app():
        """Until the entry is settled; then stop it."""
        seen = 'for i in $(seq 60); do sleep .5; kill -0 $app || exit 3; [ ! -e "$2" ] || break; done; sleep 2'
        subprocess.run(proof.window(["bash", "-c", f'"$1" & app=$!; {seen}; kill $app; wait $app; exit 0', "bash", str(app),
                                     str(home / "data/council/council.db")]),
                       env=env, check=True, timeout=120, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    entry.write_text(old)
    open_app()
    new = entry.read_text()
    need("council-launcher.py" in new and " --box claude --app " in new, "opening the updated app moved the v0.1.69 entry to the launcher")
    need(all((app.with_name(n)).read_bytes() == (tree / "scripts" / n).read_bytes() for n in NAMES), "both scripts are beside the app, unchanged")
    if shutil.which("desktop-file-validate"):
        need(not subprocess.run(["desktop-file-validate", str(entry)], capture_output=True).returncode, "desktop-file-validate accepts the entry")
    open_app()
    need(entry.read_text() == new, "the next start changes nothing")

    mine = old + "X-Mine=1\n"
    entry.write_text(mine)
    open_app()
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


def main():
    why = proof.refuse_reason(os.environ, proof.git("status", "--porcelain"), True, "")
    if why:
        proof.cannot(why)
    with tempfile.TemporaryDirectory(prefix="council-startup-", ignore_cleanup_errors=True) as folder:
        tree = Path(folder) / "tree"
        try:
            built, stand_ins = build(tree)
            print(f"Commit {proof.git('rev-parse', 'HEAD')}, with {'stand-in' if stand_ins else 'the real'} launcher scripts")
            rehearse(built, stand_ins, tree, Path(folder) / "home of $USER 100%")
        finally:
            subprocess.run(["git", "worktree", "remove", "--force", str(tree)], cwd=proof.ROOT)
    print("Passed.")


if __name__ == "__main__":
    main()
