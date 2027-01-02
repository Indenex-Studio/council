#!/usr/bin/env python3
"""Run a real `distrobox-enter` against a stand-in `podman`, to see how it behaves when a start fails
or the `container_setup_done` line never reaches the log. Evidence for ../bazzite-startup.md.

    python3 docs/bazzite-startup/enter_fixture.py <path to a distrobox-enter, e.g. from the 1.8.2.5 source>

Nothing real is touched: HOME, PATH and the cache are a temporary folder, `podman` is the script below,
and only processes this started (their own process group) are stopped. Cloud container only.
"""
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

WAIT = 5  # Seconds without returning that count as "still waiting".

PODMAN = r'''#!/usr/bin/env python3
import os, sys, time
from pathlib import Path
a, d = sys.argv[1:], Path(os.environ["FIXTURE_DIR"])
mode = os.environ["FIXTURE_MODE"]
with open(d / "calls", "a") as f:
    f.write(a[0] + "\n")
started = (d / "started").exists()
if a[0] == "start":
    if mode == "start-125":
        sys.stderr.write("Error: unable to start container: creating temporary passwd file for container x: "
                         "container x: open /x/merged/etc/passwd: no such file or directory\n")
        sys.exit(125)
    (d / "started").touch()
elif a[0] == "inspect":
    fmt = " ".join(a)
    status = "running" if started or mode == "already-running" else "exited"
    if "container_status=" in fmt:  # Evaluated by the script.
        print(f"container_status={status};\ncontainer_home=/tmp;\ncontainer_path=/usr/bin;")
    elif ".State.Status" in fmt:
        print(status)
    else:
        print(0)  # Whether groups are unshared.
elif a[0] == "logs":
    n = (d / "calls").read_text().split().count("logs")
    print("distrobox: Installing basic packages...", flush=True)
    if mode.startswith("log-ends"):  # `logs -f` ends at once; the marker is only there the third time.
        if n < 3:
            sys.exit(0)
        if mode == "log-ends-again":
            # The third one ends too. The script runs a command for each progress line, so by the time it
            # reads the marker this process is gone and its `kill` has nothing to stop.
            sys.stdout.write("distrobox: Working...\n" * 200 + "container_setup_done\n")
            sys.stdout.flush()
            os._exit(0)
    if mode == "trace-only":  # What `sh -x` logs just before the marker. The marker itself is lost.
        print("+ printf 'container_setup_done\\n'", flush=True)
    elif mode != "marker-lost":
        print("container_setup_done", flush=True)
    time.sleep(60)
elif a[0] == "exec":
    print("ENTERED", a[-1])
'''


def run(shell: str, script: Path, mode: str):
    with tempfile.TemporaryDirectory() as t:
        d = Path(t)
        (d / "bin").mkdir()
        stub = d / "bin" / "podman"
        stub.write_text(PODMAN)
        stub.chmod(0o755)
        env = {"HOME": t, "USER": "fixture", "SHELL": "/bin/sh", "PATH": f"{d}/bin:/usr/bin:/bin", "XDG_CACHE_HOME": f"{t}/c",
               "DBX_CONTAINER_MANAGER": "podman", "DBX_NON_INTERACTIVE": "1", "FIXTURE_DIR": t, "FIXTURE_MODE": mode}
        began = time.monotonic()
        with open(d / "out", "w") as out:
            # Not as root: distrobox-enter refuses some set-ups there, and the user isn't root either.
            who = {"user": 65534, "group": 65534, "extra_groups": []} if os.geteuid() == 0 else {}
            if who:
                os.chmod(d, 0o777)
            p = subprocess.Popen([shell, str(script), "box", "--", "/x/council"], cwd=t, env=env, stdin=subprocess.DEVNULL,
                                 stdout=out, stderr=out, start_new_session=True, **who)
            try:
                code = p.wait(WAIT)
            except subprocess.TimeoutExpired:
                code = None
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            p.wait()
        text = (d / "out").read_text()
        calls = (d / "calls").read_text().split() if (d / "calls").exists() else []
        return code, round(time.monotonic() - began, 1), text, calls


EXPECT = {
    "marker-shown": lambda c, o, n: c == 0 and "ENTERED /x/council" in o,
    "marker-lost": lambda c, o, n: c is None and "ENTERED" not in o,
    "trace-only": lambda c, o, n: c is None and "ENTERED" not in o,
    # The same case with both outcomes: the last `podman logs` still runs, or has ended as well.
    "log-ends": lambda c, o, n: c == 0 and "ENTERED /x/council" in o and n.count("logs") == 3,
    "log-ends-again": lambda c, o, n: c == 1 and "ENTERED" not in o and n.count("logs") == 3,
    "start-125": lambda c, o, n: c not in (0, None) and "ENTERED" not in o and n.count("start") == 1,
    "already-running": lambda c, o, n: c == 0 and "ENTERED /x/council" in o and "logs" not in n,
}


def main() -> int:
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_file():
        print(__doc__)
        return 2
    with tempfile.TemporaryDirectory() as t:
        os.chmod(t, 0o755)
        script = Path(t) / "distrobox-enter"
        script.write_text(Path(sys.argv[1]).read_text())
        script.chmod(0o755)
        bad = 0
        # Bazzite's /bin/sh is bash; Ubuntu's is dash.
        shells = [s for s in ("/bin/bash", "/bin/dash") if os.path.exists(s)]
        for shell, mode, want in ((s, m, w) for s in shells for m, w in EXPECT.items()):
            code, took, text, calls = run(shell, script, mode)
            ok = want(code, text, calls)
            bad += not ok
            how = f"still waiting after {WAIT} s" if code is None else f"exit {code} after {took} s"
            print(f"{'ok  ' if ok else 'FAIL'} {shell[5:]:<5} {mode:<16} {how}; podman start x{calls.count('start')}, logs x{calls.count('logs')}")
            if not ok:
                print(text, calls)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
