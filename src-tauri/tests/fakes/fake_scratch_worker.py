#!/usr/bin/python3
"""Exercise real temp path lookup after the controller has replaced the checkout entry."""
import os
from pathlib import Path
import subprocess
import sys

if len(sys.argv) == 1:
    expected = Path(".council-tmp").stat()
    print("ready", flush=True)
    if sys.stdin.readline() != "continue\n":
        sys.exit(2)
    role = "worker"
    identity = expected.st_dev, expected.st_ino
else:
    role = "child"
    identity = tuple(map(int, sys.argv[1:]))

for key in ("TMPDIR", "TMP", "TEMP"):
    tmp = Path(os.environ[key])
    info = tmp.stat()
    if (info.st_dev, info.st_ino) != identity:
        sys.exit(f"{key} no longer points to the original directory")
    (tmp / f"{role}-{key}").write_text("ok")

if role == "worker":
    subprocess.run([sys.executable, __file__, *map(str, identity)], close_fds=True, check=True)
