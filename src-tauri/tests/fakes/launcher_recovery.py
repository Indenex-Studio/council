#!/usr/bin/python3
"""Exercise the launcher test binary against a local repository, with no network."""
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import time


def wait_for(condition):
    deadline = time.monotonic() + 20
    while not condition():
        if time.monotonic() >= deadline:
            raise TimeoutError("Timed out waiting for checkout fixture")
        time.sleep(0.02)


def smudge():
    # Git invokes this copy during checkout, after acquiring index.lock.
    home = Path.cwd().parent
    if (home / "pause").exists():
        (home / "blocked").write_text(f"{os.getppid()} {Path.cwd()}")
        wait_for(lambda: (home / "release").exists())
    sys.stdout.buffer.write(sys.stdin.buffer.read())


def exercise(home, command, kill_parent):
    home.mkdir()
    env = dict(HOME=str(home), PATH=os.defpath, GIT_CONFIG_NOSYSTEM="1",
               GIT_CONFIG_GLOBAL=str(home / "gitconfig"), GIT_ALLOW_PROTOCOL="file",
               COUNCIL_TEST_LAUNCHER_HOME=str(home))

    def git(cwd, *args):
        return subprocess.check_output(["git", *args], cwd=cwd, env=env, text=True).strip()

    seed = home / "fixture.git"
    git(home, "init", "-q", "--template=", "-b", "main", str(seed))
    (seed / ".gitattributes").write_text("test.txt filter=hold\n")
    (seed / "test.txt").write_text("complete\n")
    outside = home / "outside"
    outside.mkdir()
    sentinel = outside / "owner-data"
    sentinel.write_text("untouched")
    (seed / "external-link").symlink_to("../outside")
    git(seed, "add", ".")
    git(seed, "-c", "user.name=Indenex", "-c", "user.email=15364122+Indenex@users.noreply.github.com",
        "commit", "-qm", "Offline checkout fixture")
    expected = git(seed, "rev-parse", "HEAD")
    helper = home / "filter"
    helper.write_bytes(Path(__file__).read_bytes())
    helper.chmod(0o700)
    (home / "gitconfig").write_text('[filter "hold"]\n smudge = ../filter\n clean = cat\n required = true\n')
    (home / "pause").touch()

    def launch():
        return subprocess.Popen(command, cwd=home, env=env, start_new_session=True,
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

    parent = launch()
    try:
        blocked = home / "blocked"
        wait_for(lambda: parent.poll() is not None or (blocked.exists() and blocked.stat().st_size))
        if parent.poll() is not None:
            raise AssertionError(parent.stdout.read())
        pid, path = blocked.read_text().split(" ", 1)
        child, first = int(pid), Path(path)
        lock = first / ".git/index.lock"
        assert first.parent == home and lock.is_file()
        inode = lock.stat().st_ino
        # Pin the disposable Git process even if a PID gets recycled.
        child_fd = os.pidfd_open(child)
        assert os.getpgid(child) == parent.pid
        assert Path(f"/proc/{child}/cwd").resolve() == first
        assert b"checkout" in Path(f"/proc/{child}/cmdline").read_bytes().split(b"\0")
        (home / "pause").unlink()
        if kill_parent:
            parent.kill()
        else:
            signal.pidfd_send_signal(child_fd, signal.SIGKILL)
            # The filter inherited Git's stderr pipe. Close it so the caller
            # can finish collecting the failed checkout's output.
            (home / "release").touch()
        assert parent.wait(timeout=10) != 0
        assert "READY " not in parent.stdout.read()
        assert lock.stat().st_ino == inode

        # Both restarts must finish while the first index is still locked.
        attempts = [launch(), launch()]
        paths = {first}
        for process in attempts:
            output, _ = process.communicate(timeout=20)
            assert process.returncode == 0, output
            path = Path(output.split("READY ", 1)[1].splitlines()[0])
            assert path.parent == home and path not in paths
            paths.add(path)
            assert git(path, "rev-parse", "HEAD") == expected
            assert git(path, "symbolic-ref", "HEAD") == "refs/heads/main"
            assert (path / "test.txt").read_text() == "complete\n"
            assert not (path / ".git/index.lock").exists()
        # Stopping a separate verified launcher must free only its own
        # slot, even while another process still owns a locked checkout.
        retired = set()
        # Exceed the slot cap in the killed-Git case so the long run is
        # independent of the surviving filter's safety timeout.
        cycles = 2 if kill_parent else 34
        for _ in range(cycles):
            result = subprocess.check_output(command, cwd=home, env={**env, "COUNCIL_TEST_RETIRE": "1"},
                                             text=True, timeout=20)
            path = Path(result.split("RETIRED ", 1)[1].splitlines()[0])
            assert path.parent == home and path not in paths and not path.exists()
            retired.add(path)
        assert len(retired) == 1
        assert sentinel.read_text() == "untouched"
        assert all((path / ".git/council-launcher.json").is_file() for path in paths)
        assert lock.stat().st_ino == inode
    finally:
        (home / "release").touch()
        if parent.poll() is None:
            parent.wait(timeout=10)
    assert select.select([child_fd], [], [], 10)[0], "Git child still running"
    os.close(child_fd)
    if kill_parent:
        assert not lock.exists()
        assert git(first, "rev-parse", "HEAD") == expected
    else:
        assert lock.stat().st_ino == inode
    print(home.name, "passed", cycles, "clean retirements")


if __name__ == "__main__":
    if len(sys.argv) == 1:
        smudge()
    else:
        if not __debug__:
            raise RuntimeError("The checkout fixture requires assertions")
        root = Path(sys.argv[1]).resolve()
        for case in ["killed-checkout", "surviving-child"]:
            exercise(root / case, sys.argv[2:], case == "surviving-child")
