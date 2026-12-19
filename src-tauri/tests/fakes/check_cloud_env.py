#!/usr/bin/env python3
"""Offline Codex stand-in. Check routing without opening any account files."""
import os
from pathlib import Path
import subprocess
import sys

assert "--cloud" in sys.argv
assert Path(os.environ["CODEX_HOME"]) == Path.cwd() / "account"
assert not any(k.startswith("GIT_") and v == "foreign" for k, v in os.environ.items())
assert os.environ["GIT_OPTIONAL_LOCKS"] == "0"
if "resume" not in sys.argv:
    subprocess.run(["git", "init", "-q", "--template="], check=True)
root = subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True)
assert Path(root.strip()) == Path.cwd()
assert subprocess.check_output(["git", "rev-parse", "--git-path", "index"], text=True).strip() == ".git/index"
print("resume" if "resume" in sys.argv else "start")
