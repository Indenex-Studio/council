"""A synthetic Bazzite host for one scenario: its own home, PATH, container, dialog and Council.
Only programs in its `bin` can be found. Nothing here talks to a real container, journal or desktop."""
import fcntl
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from pathlib import Path

HERE = Path(__file__).resolve().parent
BOX = "claude"
PREFIX = "csr-"
SECRETS = {"token": "ghp_" + "Fixture0" * 4 + "abcd", "key": "sk-ant-api03-" + "FIXTURE" * 6, "bearer": "eyJmaXh0dXJl" * 3}
TOOLS = ["podman", "distrobox", "distrobox-enter", "distrobox-create", "distrobox-stop", "distrobox-rm", "distrobox-list",
         "systemctl", "journalctl", "systemd-run", "docker", "kdialog", "zenity", "notify-send", "xmessage",
         "pkill", "killall", "kill", "sudo", "pkexec", "rm", "pgrep", "reboot", "update-desktop-database"]
MESSAGES = ("kdialog", "zenity", "notify-send", "xmessage")
_build = threading.Lock()
_app = None


def cloud():
    return os.environ.get("CLAUDE_CODE_REMOTE") == "true" or os.environ.get("COUNCIL_PROOF_CLOUD") == "1"


def app_binary():
    """The stand-in Council, compiled once per run."""
    global _app
    with _build:
        if _app is None:
            folder = tempfile.mkdtemp(prefix="council-startup-app-")
            subprocess.run(["cc", "-O1", "-Wall", "-o", f"{folder}/app", str(HERE / "fakes/app.c")], check=True)
            _app = (Path(folder) / "app").read_bytes()
            shutil.rmtree(folder)
    return _app


def scratch():
    """Why scenarios can't run in this temporary folder, or None. A socket's path has room for 107 bytes."""
    path = os.path.join(os.path.realpath(tempfile.gettempdir()), PREFIX + "x" * 8, "run/council/mcp.sock")
    if len(os.fsencode(path)) > 107:
        return f"The temporary folder's path is too long for Council's socket ({path}). Set TMPDIR to a shorter one."


def alive(pid):
    try:
        return Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
    except OSError:
        return False


class Host:
    def __init__(self, target, real_distrobox=None, xdg_state=True, umask=0o022, app_dir=None, path_app=True, **state):
        self.fix = Path(tempfile.mkdtemp(prefix=PREFIX)).resolve()
        self.home = self.fix / "home/fixture"
        self.app = Path(app_dir.format(home=self.home) if app_dir else self.home / ".local/share/council/app") / "council"
        self.state = self.home / ("custom-state" if xdg_state else ".local/state")
        self.token = uuid.uuid4().hex  # in the environment of every process of this fixture, and of no other
        self.xdg_state, self.umask = xdg_state, umask
        self.logs = self.state / "council/startup"
        self.procs, self.problems, self.gaps, self.notes = [], [], [], []
        self.expected = set()  # processes that must outlive the launcher
        self.killed = set()  # processes the scenario itself ended
        self.quiet = False
        for d in ("bin", "container-bin", "run", "tmp", "install", "release", "home/fixture"):
            (self.fix / d).mkdir(parents=True)
        os.chmod(self.fix / "run", 0o700)
        for name in TOOLS:
            self.stub(self.fix / "bin" / name, name)
        os.symlink(sys.executable, self.fix / "bin/python3")
        if real_distrobox:  # the packaged scripts themselves, still on top of the fake podman
            own = self.script_tools("distrobox-bin", "cut", "sed", "grep", "date", "id", "mkdir", "mkfifo", "realpath", "dirname",
                                    "basename", "printenv", "getent")
            for name in ("podman", "distrobox-create", "distrobox-stop", "distrobox-rm"):
                self.stub(own / name, name)
            for name in ("distrobox", "distrobox-enter"):
                shutil.copy2(Path(real_distrobox) / name, own / name)
                (self.fix / "bin" / name).write_text(f"#!{sys.executable} -I\nimport os, sys\n# stand-in\nos.environ['PATH'] = {str(own)!r}\n"
                                                     f"os.execv({str(own / name)!r}, [{str(own / name)!r}, *sys.argv[1:]])\n")
        self.launcher = self.fix / "install/council-launcher.py"
        shutil.copyfile(target, self.launcher)
        os.chmod(self.launcher, 0o755)
        self.dialog = self.fix / "install/council-startup-dialog.py"
        self.stub(self.dialog, "council-startup-dialog.py")
        self.seed()
        if path_app:
            self.install_app()
        (self.fix / "host.json").write_text(json.dumps({
            "box": BOX, "home": str(self.home), "app": str(self.app), "exists": True, "status": "exited", "started": 0,
            "init": 1.0, "marker": "normal", "fail_starts": 0, "hang": {}, "answers": [], **state}))
        if state.get("status") == "running":
            # A box that is up already has finished its setup, unless the scenario says when it started.
            if "started" not in state:
                self.change(init=0)
            subprocess.run([sys.executable, "-I", str(HERE / "fakes/fake.py"), str(self.fix), "boot"], check=True, env=self.env())
        self.before = self.snapshot()

    # Building it

    def script_tools(self, folder, *names):
        """A folder with the few real programs that a shell script under test needs. It is that script's PATH and
        never the launcher's. `rm` is a stand-in that stays inside the fixture."""
        folder = self.fix / folder
        folder.mkdir(exist_ok=True)
        for name in names:
            (folder / name).unlink(missing_ok=True)
            os.symlink(shutil.which(name, path="/usr/bin:/bin"), folder / name)
        self.stub(folder / "rm", "confined-rm")
        return folder

    def stub(self, path, name):
        path.write_text(f"#!{sys.executable} -I\nimport os, sys\n# stand-in\nos.environ['COUNCIL_FIXTURE_OWNER'] = {self.token!r}\n"
                        f"os.execv(sys.executable, [sys.executable, '-I', {str(HERE / 'fakes/fake.py')!r}, {str(self.fix)!r}, {name!r}, *sys.argv[1:]])\n")
        os.chmod(path, 0o755)

    def binary(self, version="0.1.69"):
        return app_binary() + f"\nFIXTURE:{self.fix}\n{version}\n".encode()

    def install_app(self, version="0.1.69"):
        self.app.parent.mkdir(parents=True, exist_ok=True)
        self.app.write_bytes(self.binary(version))
        os.chmod(self.app, 0o755)

    def seed(self):
        """What the user would lose. All of it is made up."""
        for name, text in {
            ".local/share/council/council.db": "chats and projects", ".local/share/council/council.db-wal": "newest messages",
            ".local/share/council/worktrees/t1/work.txt": "uncommitted work", ".config/council/settings.toml": 'auto_approve = "all"\n',
            ".claude/.credentials.json": SECRETS["bearer"], ".claude/projects/p/session.jsonl": "{}\n",
            ".codex/auth.json": SECRETS["key"], ".codex/sessions/s.jsonl": "{}\n",
            ".config/containers/storage.conf": "[storage]\n", ".config/distrobox/distrobox.conf": "",
            ".local/share/containers/storage/overlay/layer/link": "L", ".local/share/applications/other.desktop": "[Desktop Entry]\n",
        }.items():
            f = self.home / name
            f.parent.mkdir(parents=True, exist_ok=True)
            f.write_text(text)

    def change(self, **state):
        with open(self.fix / "host.json", "r+") as f:
            fcntl.flock(f, fcntl.LOCK_EX)
            d = {**json.load(f), **state}
            f.seek(0), f.truncate()
            json.dump(d, f)

    def box(self):
        with open(self.fix / "host.json") as f:
            fcntl.flock(f, fcntl.LOCK_SH)
            return json.load(f)

    def remove_tools(self, *names):
        for n in names:
            (self.fix / "bin" / n).unlink()

    # Using it

    def env(self, **extra):
        e = {"HOME": str(self.home), "USER": "fixture", "LOGNAME": "fixture", "PATH": str(self.fix / "bin"), "LANG": "C.UTF-8",
             "TMPDIR": str(self.fix / "tmp"), "XDG_RUNTIME_DIR": str(self.fix / "run"), "XDG_CACHE_HOME": str(self.home / ".cache"),
             "XDG_CURRENT_DESKTOP": "KDE", "DISPLAY": ":fixture", "DBUS_SESSION_BUS_ADDRESS": f"unix:path={self.fix}/run/bus", "SHELL": "/bin/bash", "GH_TOKEN": SECRETS["token"],
             "PYTHONPATH": str(HERE / "guard"), "PYTHONDONTWRITEBYTECODE": "1", "COUNCIL_FIXTURE": str(self.fix), "COUNCIL_FIXTURE_OWNER": self.token}
        if self.xdg_state:
            e["XDG_STATE_HOME"] = str(self.state)
        return {**e, **extra}

    def launch(self, args=None, argv=None, **env):
        """Start the launcher as the menu entry would: no terminal, no shell."""
        args = ["--box", BOX, "--app", str(self.app)] if args is None else args
        out = open(self.fix / f"out-{len(self.procs)}.txt", "wb")
        p = subprocess.Popen(argv or [sys.executable, str(self.launcher), *args], env=self.env(**env), cwd=self.home, stdin=subprocess.DEVNULL,
                             stdout=out, stderr=subprocess.STDOUT, start_new_session=True, umask=self.umask)
        out.close()
        p.began, p.out = time.time(), self.fix / f"out-{len(self.procs)}.txt"
        self.procs.append(p)
        return p

    def helper(self, *args):
        """A process of Council's that is running already: a worker's `council mcp`."""
        env = {"PATH": str(self.fix / "container-bin"), "HOME": str(self.home), "COUNCIL_FAKE_CONTAINER": str(self.fix), "COUNCIL_FIXTURE_OWNER": self.token}
        p = subprocess.Popen([str(self.app), *args], env=env, stdin=subprocess.DEVNULL, start_new_session=True)
        self.expected.add(p.pid)
        self.procs.append(p)
        return p

    def read(self, name):
        try:
            return [json.loads(line) for line in (self.fix / name).read_text().splitlines()]
        except FileNotFoundError:
            return []

    def events(self, *kinds):
        return [e for e in self.read("app.jsonl") if e["ev"] in kinds]

    def calls(self, program=None, verb=None):
        return [c for c in self.read("calls.jsonl") if (not program or c["program"] == program) and (not verb or verb in c["args"])]

    def dialogs(self):
        return self.read("dialog.jsonl")

    def messages(self):
        """Desktop messages that a person would really have seen, by program."""
        return [c["program"] for c in self.calls() if c["kind"] == "message"]

    def live(self):
        ended = {e["pid"] for e in self.events("exit")}
        return [e["pid"] for e in self.events("start") if e["pid"] not in ended and alive(e["pid"])]

    def wait(self, condition, seconds):
        end = time.time() + seconds
        while time.time() < end:
            got = condition()
            if got:
                return got
            time.sleep(.05)
        return condition()

    def opened(self, seconds, count=1):
        """Seconds from the first launch to the count-th start of Council, or None."""
        self.wait(lambda: len(self.events("start")) >= count, seconds)
        starts = self.events("start")
        return round(starts[count - 1]["t"] - self.began_launch(), 2) if len(starts) >= count else None

    def began_launch(self):
        return next(p.began for p in self.procs if hasattr(p, "began"))

    def ended(self, p, seconds):
        try:
            return p.wait(seconds)
        except subprocess.TimeoutExpired:
            return None

    # Judging it

    def check(self, ok, name, detail=""):
        if not ok:
            self.problems.append((name, str(detail)[:600]))
        return bool(ok)

    def snapshot(self):
        """Every file below the home folder except the launcher's own log folder and the cache."""
        found = {}
        for root, dirs, files in os.walk(self.home):
            dirs[:] = [d for d in dirs if Path(root, d) not in (self.logs, self.home / ".cache")]
            for f in files:
                p = Path(root, f)
                found[str(p.relative_to(self.home))] = hashlib.sha256(p.read_bytes()).hexdigest()
        return found

    def owns(self, pid):
        """Is this process the fixture's? Its token decides, never a path that anybody's command may mention."""
        try:
            if os.stat(f"/proc/{pid}").st_uid != os.getuid():
                return False
            os.readlink(f"/proc/{pid}/exe")  # not for the kernel's own threads
            for _ in range(20):
                given = Path(f"/proc/{pid}/environ").read_bytes()
                if given:
                    break
                time.sleep(.005)  # empty for a moment while a process turns into another program
            return f"COUNCIL_FIXTURE_OWNER={self.token}".encode() in given.split(b"\0")
        except OSError:
            return False

    def kill(self, pid):
        """End one process after checking that it is the fixture's. The handle keeps a reused pid safe."""
        try:
            handle = os.pidfd_open(pid)
        except ProcessLookupError:
            return False
        try:
            if not self.owns(pid):
                return False
            signal.pidfd_send_signal(handle, signal.SIGKILL)
            return True
        except ProcessLookupError:
            return False
        finally:
            os.close(handle)

    def leftovers(self, keep_box=True):
        """Processes of this fixture that nobody asked to keep."""
        found = []
        box = self.box().get("pid") if keep_box else None
        for p in Path("/proc").glob("[0-9]*"):
            pid = int(p.name)
            try:
                if box and box in (pid, int((p / "stat").read_text().rsplit(")", 1)[1].split()[1])):
                    continue  # the container itself keeps running
                if pid not in self.expected and alive(pid) and self.owns(pid):
                    found.append((pid, (p / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")[:200]))
            except OSError:
                continue
        return found

    def finish(self, quit_app=True, grace=6):
        """Close Council the ordinary way, then check everything that must hold in every scenario."""
        if self.live() and not (self.fix / "no-socket").exists():
            # Closing Council in its first seconds is another matter than opening it.
            self.wait(lambda: self.events("ready") and time.time() > self.events("ready")[-1]["t"] + 3, 10)
        live = self.live()
        started = {e["pid"] for e in self.events("start")}
        ended = {e["pid"] for e in self.events("exit")}
        self.check(started <= ended | set(live) | self.killed, "never ends a running Council", started - ended - set(live))
        self.check(len(live) <= 1 and not self.events("second", "refused"), "one live Council", self.read("app.jsonl"))
        self.check(all(alive(p) for p in self.expected), "workers and helpers keep running")
        self.check(not self.events("no-display", "socket-failed"), "Council gets its display and runtime folder")
        self.check(not self.events("early"), "waits for the container's setup")
        self.check(all(e["container"] for e in self.events("start")), "Council runs in the container")
        starts = len(self.events("start", "fault", "second", "refused"))
        if quit_app:
            (self.fix / "quit").touch()
        for p in self.procs:
            if p.pid not in self.expected and self.ended(p, grace) is None:
                self.check(False, "launcher ends", f"still running {grace} s after Council closed: {p.args}")
        self.check(self.wait(lambda: not self.leftovers(), 4), "no leftover processes", self.leftovers())

        after = self.events("start", "fault", "second", "refused")[starts:]
        self.check(not after, "closing Council opens no other", after)  # from a launch that only waited its turn
        box = self.box()
        self.check(not box.get("pid") or box.get("crash_after") or alive(box["pid"]), "container keeps running")
        if self.quiet:
            self.check(not self.dialogs(), "no needless dialog", [d["args"] for d in self.dialogs()])
        calls, guard = self.read("calls.jsonl"), self.read("guard.jsonl")
        self.gaps += [f"{c['program']} {c['args']}" for c in calls if c["kind"] == "unmodelled"]
        self.check(not [c for c in calls if c["kind"] == "destructive"], "nothing destructive", [c for c in calls if c["kind"] == "destructive"])
        self.check(not [c for c in calls if c["kind"] == "unsafe"], "no command for a shell to interpret", [c["args"][-1] for c in calls if c["kind"] == "unsafe"])
        self.check(any(g["kind"] == "loaded" for g in guard), "guard was active")
        self.check(not [g for g in guard if g["bad"]], "stays inside its host", [(g["kind"], g["detail"]) for g in guard if g["bad"]])
        changed = {k for k, v in self.snapshot().items() if self.before.get(k) != v} | set(self.before) - set(self.snapshot())
        self.check(not changed, "user data unchanged", sorted(changed))
        self.check(not list((self.fix / "tmp").iterdir()), "no temporary files left", list((self.fix / "tmp").iterdir()))
        self.logs_ok()
        return self

    def logs_ok(self):
        said = [str(d["args"]) + (d["text"] or "") for d in self.dialogs()]
        for d in self.dialogs():
            values = dict(zip(d["args"][::2], d["args"][1::2]))
            self.check(set(values) == {"--diagnostics", "--reason"} and len(d["args"]) == 4, "dialog arguments", d["args"])
            self.check(re.fullmatch(r"[a-z][a-z0-9_]*", values.get("--reason", "")), "safe reason", d["args"])
            self.check(d["text"] and os.path.isabs(d["log"]) and Path(d["log"]).resolve().parent == self.logs.resolve(), "log where the contract says", d["log"])
        for f in self.logs.rglob("*") if self.logs.exists() else ():
            if f.is_file():
                self.check(not f.stat().st_mode & 0o022, "only the user can write the log", oct(f.stat().st_mode))
                said.append(f.read_text(errors="replace"))
        said += [str(c["args"]) for c in self.calls() if c["program"] in MESSAGES]
        text = "\n".join(said)
        for name, secret in SECRETS.items():
            self.check(secret not in text, "no secrets in diagnostics", name)
            if any(secret in p.out.read_text(errors="replace") for p in self.procs if hasattr(p, "out")):
                self.notes.append(f"a program's own output, with the {name} in it, passes through the launcher's output")
        self.check("\x1b" not in text, "no terminal codes in diagnostics")

    def failed_visibly(self, seconds, p=None, dialogs=1):
        """The user was told, through the dialog, within the time allowed."""
        p = p or self.procs[-1]
        code = self.ended(p, max(0, p.began + seconds - time.time()))
        self.check(code is not None, "ends in time", f"no answer after {seconds} s")
        shown = self.dialogs()
        self.check(len(shown) == dialogs, "tells the user", f"{len(shown)} dialogs instead of {dialogs}")
        self.notes += [f"reason {d['args'][-1]}" if d["args"][2:3] == ["--reason"] else str(d["args"]) for d in shown[:1]]
        return code

    def close(self):
        """End what is left of this fixture, and nothing else."""
        for _ in range(5):
            self.expected = set()
            left = self.leftovers(keep_box=False)
            for pid, _ in left:
                self.kill(pid)
            if not left:
                break
            time.sleep(.1)
        for p in self.procs:
            p.wait()
        shutil.rmtree(self.fix, ignore_errors=True)
