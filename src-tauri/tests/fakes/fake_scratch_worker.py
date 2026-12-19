#!/usr/bin/python3
"""Exercise real temp path lookup after the controller has replaced the checkout entry."""
import os
from pathlib import Path
import subprocess
import sys

tmp = Path(os.environ["TMPDIR"])
assert tmp == Path("/var/tmp")
expected = tmp.stat()
assert expected.st_mode & 0o7777 == 0o700 and expected.st_uid == os.geteuid()
assert os.path.ismount(tmp)

if sys.argv[1:] == ["compile"]:
    assert not any(tmp.iterdir())
    source = tmp / "fixture.rs"
    source.write_text('#[test] fn output() { std::fs::write(std::env::temp_dir().join("result"), "ok").unwrap(); }')
    exe = tmp / "fixture"
    subprocess.run(["rustc", "--test", source, "-o", exe], check=True)
    subprocess.run([exe], check=True)
    assert (tmp / "result").read_text() == "ok"
    sys.exit(0)

if len(sys.argv) == 1:
    assert not any(tmp.iterdir())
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
    for key in ("TMPDIR", "TMP", "TEMP"):
        assert (tmp / f"child-{key}").read_text() == "ok"
