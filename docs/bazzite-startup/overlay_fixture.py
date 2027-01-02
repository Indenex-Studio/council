#!/usr/bin/env python3
"""Does "merged/etc/passwd: no such file" prove that a container's overlay isn't mounted? Evidence for
../bazzite-startup.md. As root in a throwaway cloud container:

    COUNCIL_FIXTURE_CLOUD=1 python3 docs/bazzite-startup/overlay_fixture.py

It makes small overlays of its own in a private mount namespace, on a tmpfs, damages them and opens the file with
the flags Podman uses. No container or container storage is involved, and all of it is gone when it ends.
"""
import errno
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


def nothing(_):
    pass


def drop(name):
    return lambda d: shutil.rmtree(d / name)


# What was done to the overlay, whether passwd can still be read, and whether opening it as Podman does works.
CASES = [
    ("intact", nothing, True, None),
    ("passwd deleted in the container", lambda d: (d / "merged/etc/passwd").unlink(), False, None),
    ("/etc deleted in the container", drop("merged/etc"), False, errno.ENOENT),
    ("lower layer's files gone", drop("lower"), False, errno.ENOENT),
    ("upper folder gone", drop("upper"), True, errno.ENOENT),
    ("work folder gone", drop("work"), True, errno.ENOENT),
    ("unmounted", lambda d: subprocess.run(["umount", str(d / "merged")], check=True), False, errno.ENOENT),
]


def inside(base):
    subprocess.run(["mount", "-t", "tmpfs", "fixture", str(base)], check=True)
    bad = 0
    for n, (what, damage, readable, want) in enumerate(CASES):
        d = base / str(n)
        for name in ("lower/etc", "upper", "work", "merged"):
            (d / name).mkdir(parents=True)
        (d / "lower/etc/passwd").write_text("root:x:0:0::/:/bin/sh\n")
        subprocess.run(["mount", "-t", "overlay", "overlay", "-o", f"lowerdir={d}/lower,upperdir={d}/upper,workdir={d}/work",
                        str(d / "merged")], check=True)
        damage(d)
        passwd, got = d / "merged/etc/passwd", None
        can_read = passwd.exists()
        try:
            os.close(os.open(passwd, os.O_CREAT | os.O_APPEND | os.O_WRONLY, 0o600))
        except OSError as e:
            got = e.errno
        mounted = os.path.ismount(d / "merged")
        ok = got == want and can_read == readable and mounted == (what != "unmounted")
        bad += not ok
        print(f"{'ok  ' if ok else 'FAIL'} {what:<32} mounted={mounted!s:<5} readable={can_read!s:<5} open: {errno.errorcode[got] if got else 'works'}")
    return 1 if bad else 0


def main():
    if os.environ.get("COUNCIL_FIXTURE_CLOUD") != "1" or os.geteuid() != 0:
        print(__doc__)
        return 2
    if len(sys.argv) == 3 and sys.argv[1] == "--inside":
        if os.readlink("/proc/self/ns/mnt") == os.readlink(f"/proc/{os.getppid()}/ns/mnt"):
            print("not in a mount namespace of its own")
            return 2
        return inside(Path(sys.argv[2]))
    with tempfile.TemporaryDirectory() as t:
        return subprocess.run(["unshare", "--mount", "--propagation", "private", sys.executable, os.path.abspath(__file__), "--inside", t]).returncode


if __name__ == "__main__":
    sys.exit(main())
