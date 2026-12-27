"""Loaded into the launcher under test through PYTHONPATH. Records what it does and refuses to run any
program outside the fixture, so a missing fake can't fall through to a real tool, even by absolute path."""
import json
import os
import shutil
import sys
import time

HOME = os.environ.get("COUNCIL_FIXTURE", "")
FD = os.open(os.path.join(HOME, "guard.jsonl"), os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_CLOEXEC, 0o600)
ME = os.getpid()
busy = False


def note(kind, detail, bad=False):
    line = json.dumps({"kind": kind, "detail": detail, "bad": bad, "pid": os.getpid(), "t": time.time()}) + "\n"
    os.write(FD, line.encode())


def inside(path):
    return os.path.realpath(path).startswith(HOME + "/") or os.path.abspath(path).startswith(HOME + "/")


def parent(pid):
    try:
        with open(f"/proc/{pid}/stat") as f:
            return int(f.read().rsplit(")", 1)[1].split()[1])
    except (OSError, ValueError, IndexError):
        return 0


def ours(pid):
    """A process this launcher started, or one that is gone already."""
    pid = abs(pid)
    if not os.path.exists(f"/proc/{pid}"):
        return True
    while pid > 1:
        if pid in (ME, os.getpid()):
            return True
        pid = parent(pid)
    return False


def run(program, args, env):
    args = [os.fsdecode(a) for a in ([args] if isinstance(args, (str, bytes)) else args or [])]
    program = os.fsdecode(program or (args[0] if args else ""))
    path = (env or os.environ).get("PATH", os.defpath) if not isinstance(env, (list, tuple)) else os.environ.get("PATH")
    found = program if "/" in program else shutil.which(program, path=path)
    if os.path.basename(program) in ("sh", "bash", "dash", "zsh", "env"):
        note("shell", [program, *args], True)
        raise FileNotFoundError(2, "fixture: no shells", program)
    if not found or not os.path.exists(found):
        note("absent", [program, *args])
        return  # the launcher sees the ordinary "no such file"
    python = os.path.basename(found).startswith("python") and any(inside(a) for a in args[1:] if a.startswith("/"))
    if not (python or os.path.abspath(found).startswith(HOME + "/")):
        note("outside", [found, *args], True)
        raise FileNotFoundError(2, "fixture: not in this host", program)
    note("run", [found, *args])


def write(path):
    """Changing anything outside the fixture is refused: the machine running this has a home folder too."""
    if isinstance(path, (str, bytes, os.PathLike)):
        name = os.path.abspath(os.fsdecode(path))
        if not name.startswith(HOME + "/") and not name.startswith(("/dev/null", "/proc/self/")) and not os.path.isdir(name):
            note("write", name, True)
            raise PermissionError(13, "fixture: outside this host", name)


CHANGES = {"os.mkdir": 1, "os.remove": 1, "os.rmdir": 1, "os.rename": 2, "os.link": 2, "os.symlink": 2, "os.chmod": 1, "os.truncate": 1,
           "os.utime": 1, "os.chown": 1}


def hook(event, args):
    global busy
    if busy or not event.startswith(("subprocess.", "os.", "open", "socket.connect", "pty.", "shutil.rmtree")):
        return
    busy = True
    try:
        if event == "subprocess.Popen":
            run(args[0], args[1], args[3])
        elif event in ("os.exec", "os.posix_spawn"):
            run(args[0], args[1], args[2])
        elif event in ("os.system", "pty.spawn"):
            note("shell", str(args[0]), True)
            raise PermissionError("fixture: no shells")
        elif event in ("os.kill", "os.killpg"):
            pid, sig = args
            if sig and not ours(pid):
                note("kill", [pid, int(sig)], True)
                raise PermissionError("fixture: not your process")
        elif event == "socket.connect" and not (isinstance(args[1], (str, bytes)) and inside(os.fsdecode(args[1]))):
            note("connect", repr(args[1]), True)
            raise ConnectionRefusedError(111, "fixture: no network or desktop")
        elif event == "open" and isinstance(args[0], (str, bytes)):
            name = os.fsdecode(args[0])
            if any(f"/{d}/" in name for d in (".claude", ".codex")):
                note("private", name, True)
            if (args[2] or 0) & (os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC):
                write(name)
        elif event in CHANGES:
            for path in args[:CHANGES[event]]:
                write(path)
        elif event == "shutil.rmtree":
            note("rmtree", str(args[0]), not inside(str(args[0])))
    finally:
        busy = False


note("loaded", sys.argv[:1] if hasattr(sys, "argv") else [])
sys.addaudithook(hook)
