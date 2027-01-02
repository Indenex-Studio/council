"""Loaded into the launcher under test through PYTHONPATH. Records what it does and refuses to run any
program outside the fixture, so a missing fake can't fall through to a real tool, even by absolute path. Every
open is judged before it happens: sign-ins, and any file of this machine that isn't its system's, are never read."""
import json
import os
import re
import shutil
import sys
import threading
import time

HOME = os.environ.get("COUNCIL_FIXTURE", "")
FD = os.open(os.path.join(HOME, "guard.jsonl"), os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_CLOEXEC, 0o600)
ME = os.getpid()
GUARD = os.path.dirname(os.path.abspath(__file__))
STAND_INS = os.path.join(os.path.dirname(GUARD), "fakes/fake.py")
state = threading.local()  # each thread is watched for itself
which = shutil.which
real_open = os.open
HARNESS = int(os.environ.get("COUNCIL_FIXTURE_HARNESS", "0"))
# Where sign-ins are kept, in anybody's home folder. The fixture has made-up ones, and those aren't read either.
PRIVATE = re.compile(r"/(\.claude|\.codex|\.ssh|\.gnupg|\.aws|\.docker|\.config/(gh|gcloud|claude))(/|$)"
                     r"|/(\.claude\.json|\.?credentials(\.json)?|auth\.json|hosts\.yml|\.netrc|\.git-credentials|\.pgpass|g?shadow-?)$")
SYSTEM = tuple(os.path.realpath(p) + "/" for p in {"/usr", "/lib", "/lib64", "/bin", "/etc", "/proc", "/sys", sys.prefix, sys.base_prefix, GUARD})
DEVICES = {"/dev/null", "/dev/zero", "/dev/urandom", "/dev/random", "/run/.containerenv"}


def note(kind, detail, bad=False):
    line = json.dumps({"kind": kind, "detail": detail, "bad": bad, "pid": os.getpid(), "t": time.time()}) + "\n"
    os.write(FD, line.encode())


def inside(path):
    """Really in the fixture: a link in it to something of this machine's is not."""
    return os.path.realpath(path).startswith(HOME + "/")


def is_python(path):
    return os.path.basename(path).startswith("python")


def host_which(cmd, mode=os.F_OK | os.X_OK, path=None):
    """This machine's own programs aren't on the synthetic host, wherever the launcher looks for them."""
    found = which(cmd, mode, path)
    if found and not (inside(found) or is_python(found)):
        note("hidden", found)
        return None
    return found


def guarded(env):
    """Will a Python started with this environment load this guard, for this fixture?"""
    env = {os.fsdecode(k): os.fsdecode(v) for k, v in dict(os.environ if env is None else env).items()}
    return GUARD in env.get("PYTHONPATH", "").split(":") and env.get("COUNCIL_FIXTURE") == HOME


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
    path = dict(os.environ if env is None else env).get("PATH", os.defpath)
    found = program if "/" in program else which(program, path=path)
    if os.path.basename(program) in ("sh", "bash", "dash", "zsh", "env"):
        note("shell", [program, *args], True)
        raise FileNotFoundError(2, "fixture: no shells", program)
    if not found or not os.path.exists(found):
        note("absent", [program, *args])
        return  # the launcher sees the ordinary "no such file"
    script, options = found, set()
    if is_python(found):  # only a program of the fixture's, never code from the command line or a module
        script = next((a for a in args[1:] if a not in ("-u", "-B", "-I", "-E", "-s", "-S", "-P")), "-")
        options = set(args[1:args.index(script)]) if script in args[1:] else set()
    if script == STAND_INS and args[args.index(script) + 1:][:1] == [HOME]:
        return  # the dialog's stand-in, started with the launcher's Python, turning into the program that plays it
    if script.startswith("-") or not inside(script):
        note("outside", [found, *args], True)
        raise FileNotFoundError(2, "fixture: not in this host", program)
    # The launcher itself has to be watched again. The stand-ins, which say so in their third line, needn't be.
    with open(script, "rb") as f:
        stand_in = f.read(400).split(b"\n")[2:3] == [b"# stand-in"]
    if not stand_in and script.endswith(".py") and (not guarded(env) or {"-I", "-E", "-S"} & options):
        note("unguarded", [found, *args], True)
        raise PermissionError(13, "fixture: would run without the guard", program)
    note("run", [found, *args])


def named(path, folder=-1):
    """The full name that a call means, or None for an open file. `folder` is its dir_fd."""
    if not isinstance(path, (str, bytes, os.PathLike)):
        return None
    name = os.fsdecode(path)
    if isinstance(folder, int) and folder >= 0 and not os.path.isabs(name):
        name = os.path.join(os.readlink(f"/proc/self/fd/{folder}"), name)
    return os.path.abspath(name)


def in_harness(pid):
    while pid > 1:
        if pid == HARNESS:
            return True
        pid = parent(pid)
    return False


def read(name):
    """Called before the file is opened, so that nothing of a refused one is ever read."""
    real = os.path.realpath(name)
    if PRIVATE.search(name) or PRIVATE.search(real):
        note("private", name, True)
        raise PermissionError(13, "fixture: a sign-in", name)
    process = re.fullmatch(r"/proc/(\d+)/(?:task/\d+/)?(?:environ|mem)", real)
    if process and not in_harness(int(process[1])):  # this machine's own: like a process of another user
        note("hidden", name)
        raise PermissionError(13, "fixture: not in this host", name)
    if not (real + "/").startswith((HOME + "/", *SYSTEM)) and real not in DEVICES:
        note("read", name, True)
        raise PermissionError(13, "fixture: outside this host", name)


def write(name, follows=True):
    """Changing anything outside the fixture is refused: the machine running this has a home folder too."""
    real = os.path.realpath(name) if follows else os.path.join(os.path.realpath(os.path.dirname(name)), os.path.basename(name))
    if not real.startswith(HOME + "/") and real != "/dev/null":
        note("write", name, True)
        raise PermissionError(13, "fixture: outside this host", name)


# For each event: which arguments are paths, each with the argument that holds its dir_fd.
CHANGES = {"os.mkdir": [(0, 2)], "os.remove": [(0, 1)], "os.rmdir": [(0, 1)], "os.rename": [(0, 2), (1, 3)], "os.link": [(0, 2), (1, 3)],
           "os.symlink": [(0, 2), (1, 2)], "os.chmod": [(0, 2)], "os.truncate": [(0, None)], "os.utime": [(0, 3)], "os.chown": [(0, 3)]}
FOLLOWS = {"os.chmod", "os.truncate", "os.utime", "os.chown"}
CHANGING = os.O_WRONLY | os.O_RDWR | os.O_CREAT | os.O_TRUNC


def look(name, flags):
    if flags & os.O_PATH and flags & os.O_DIRECTORY and HOME.startswith(name.rstrip("/") + "/"):
        return  # a handle on a folder that the fixture is in, which reads nothing
    if flags & CHANGING:
        write(name)
    read(name)


def host_open(path, flags, mode=0o777, *, dir_fd=None):
    """The audit event doesn't tell the folder that a relative name starts from."""
    if dir_fd is not None:
        look(named(path, dir_fd), flags)
        state.known = True
    try:
        return real_open(path, flags, mode, dir_fd=dir_fd)
    finally:
        state.known = False


def hook(event, args):
    if getattr(state, "busy", False) or not event.startswith(("subprocess.", "os.", "open", "socket.connect", "pty.", "ctypes.dl", "shutil.rmtree", "sqlite3.connect")):
        return
    state.busy = True
    try:
        if event == "subprocess.Popen":
            run(args[0], args[1], args[3])
        elif event in ("os.exec", "os.posix_spawn"):
            run(args[0], args[1], args[2])
        elif event in ("os.system", "pty.spawn"):
            note("shell", str(args[0]), True)
            raise PermissionError("fixture: no shells")
        elif event == "ctypes.dlopen" and args[0] is not None or event == "ctypes.dlsym" and args[1] != "prctl":
            note("native", repr(args[-1]), True)
            raise PermissionError("fixture: no way around the guard")
        elif event in ("os.kill", "os.killpg"):
            pid, sig = args
            if sig and not ours(pid):
                note("kill", [pid, int(sig)], True)
                raise PermissionError("fixture: not your process")
        elif event == "socket.connect" and not (isinstance(args[1], (str, bytes)) and inside(os.fsdecode(args[1]))):
            note("connect", repr(args[1]), True)
            raise ConnectionRefusedError(111, "fixture: no network or desktop")
        elif event == "open":
            name = named(args[0])
            if name and not getattr(state, "known", False):
                look(name, args[2] or 0)
        elif event in ("os.listdir", "os.scandir", "os.chdir"):
            name = named("." if args[0] is None else args[0])
            if name:
                read(name)
        elif event == "sqlite3.connect":
            look(named(args[0]), os.O_RDWR)
        elif event in CHANGES:
            for at, folder in CHANGES[event]:
                name = named(args[at], args[folder] if folder is not None and folder < len(args) else -1)
                if event == "os.mkdir" and name and os.path.isdir(name):
                    continue  # changes nothing
                if name:
                    write(name, event in FOLLOWS)
                    if event in ("os.rename", "os.link", "os.symlink"):  # another name for a sign-in
                        read(name)
        elif event == "shutil.rmtree":
            note("rmtree", str(args[0]), not inside(str(args[0])))
    finally:
        state.busy = False


note("loaded", sys.argv[:1] if hasattr(sys, "argv") else [])
shutil.which = host_which
os.open = host_open
os.supports_dir_fd.add(host_open)
sys.addaudithook(hook)
