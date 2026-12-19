#!/usr/bin/python3
"""Exercise install.sh with a temporary home, a fake release and no network."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


def test_install():
    installer = Path(__file__).with_name("install.sh").resolve()
    with tempfile.TemporaryDirectory() as root:
        home = Path(root)
        for tool in ["gh", "update-desktop-database"]:
            shutil.copyfile(__file__, home / tool)
            (home / tool).chmod(0o700)
        app = home / ".local/share/council/app/council"
        app.parent.mkdir(parents=True)
        env = dict(HOME=root, TMPDIR=root, PATH=f"{root}:/usr/bin:/bin", CONTAINER_ID="fixture")
        legacy = '{"ok":true}'
        for tag, hello, expected in [
            (["v0.1.3"], legacy, True),
            ([], legacy, False),
            ([], '{"ok":true,"worker_isolation":true}', True),
            (["v1"], '{"ok":true,"worker_isolation":false}', False),
            (["v1"], '{"ok":true,"worker_isolation":null}', False),
            (["v1"], '{"ok":false}', False),
            (["v1"], 'malformed', False),
        ]:
            app.write_text("previous installation")
            result = subprocess.run(["bash", installer, *tag], env={**env, "HELLO": hello},
                                    cwd=home, capture_output=True, timeout=15)
            assert (result.returncode == 0) == expected, (tag, hello, result.stderr)
            assert (app.read_text() != "previous installation") == expected
        print("Seven installer cases passed")


if __name__ == "__main__":
    # Use this fixture itself for all tools that could contact a service or desktop.
    name = Path(sys.argv[0]).name
    if name == "gh":
        assert sys.argv[1:3] == ["release", "download"]
        dest = Path(sys.argv[sys.argv.index("--dir") + 1])
        shutil.copyfile(__file__, dest / "council-linux-x86_64")
    elif name == "council-linux-x86_64":
        assert sys.argv[1:] == ["node"]
        assert sys.stdin.readline().strip() == '{"op":"hello"}'
        print(os.environ["HELLO"])
    elif name != "update-desktop-database":
        test_install()
