#!/usr/bin/env python3
"""Control: the smallest launcher that meets the contract, so a scenario nobody can pass is noticed.
Not for users: `test_suite.py` also breaks it line by line to show that each check bites."""
import argparse
import fcntl
import os
import re
import signal
import socket
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
STATE = Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local/state") / "council/startup"
RUNTIME = Path(os.environ["XDG_RUNTIME_DIR"])
STEP, SETUP, READY = 4, 20, 8


class Failed(Exception):
    pass


def clean(text):
    text = re.sub(r"\x1b\[[0-9;]*m", "", text[:4000])
    text = re.sub(r"(?i)\bbearer\s+\S+", "Bearer [removed]", text)
    text = re.sub(r"\b(ghp_|sk-)[\w-]+", "[removed]", text)
    return re.sub(r"(?i)\b(\w*(token|key|secret|password))(=|\s+)\S+", r"\1\3[removed]", text)


def log(text):
    STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
    path = STATE / "launcher.log"
    if path.exists() and path.stat().st_size > 30_000:
        path.replace(STATE / "launcher.log.1")
    with open(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600), "a") as f:
        f.write(f"{time.strftime('%FT%T')} {clean(text)}\n")
    return path


def ask(*command, seconds=STEP):
    """Run one program with a time limit and end all of it when that passes: (exit code, output)."""
    try:
        p = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
    except FileNotFoundError:
        raise Failed(f"{command[0]}_missing", f"{command[0]} not found")
    try:
        out = p.communicate(timeout=seconds)[0].decode(errors="replace")
    except subprocess.TimeoutExpired:
        os.killpg(p.pid, signal.SIGKILL)
        p.communicate()
        raise Failed("container_start_timeout" if command[1] == "start" else "podman_unresponsive", f"{command[:2]} gave no answer in {seconds} s")
    log(f"{command[:2]} exit code {p.returncode}: {out[-2000:]}")
    return p.returncode, out


def running(app):
    for p in Path("/proc").glob("[0-9]*"):
        try:
            argv = (p / "cmdline").read_bytes().decode(errors="replace").split("\0")
            state = (p / "stat").read_text().rsplit(")", 1)[1].split()[0]
        except OSError:
            continue
        if argv[0] == app and argv[1:2] not in (["mcp"], ["node"]) and state != "Z":
            return True
    return False


def ready():
    with socket.socket(socket.AF_UNIX) as s:
        try:
            s.connect(str(RUNTIME / "council/mcp.sock"))
            return True
        except OSError:
            return False


def prepare(box, app):
    code, out = ask("podman", "inspect", "--type", "container", "--format", "{{.State.Status}}/{{.State.Health.Status}}", box)
    if code:
        raise Failed("container_missing", out)
    status, _, health = out.strip().partition("/")
    if status == "running" and health == "unhealthy":
        raise Failed("container_unhealthy", "its health check fails")
    if status == "paused":
        raise Failed("container_paused", out)
    if status != "running":
        for attempt in range(3):
            code, out = ask("podman", "start", box, seconds=2 * STEP)
            if not code:
                break
            time.sleep(attempt + 1)
        else:
            raise Failed("container_start_failed", f"exit code {code}: {out}")
    end = time.monotonic() + SETUP
    while True:  # idle: the entrypoint waits in its own `sleep`, whatever the log says
        code, out = ask("podman", "top", box, "args")
        if code:
            raise Failed("container_exited", out)
        if re.search(r"^sleep ", out, re.M):
            break
        if time.monotonic() > end:
            raise Failed("container_init_timeout", "setup didn't finish")
        time.sleep(.3)
    code, out = ask("podman", "exec", box, "test", "-x", app)
    if code:
        raise Failed("app_missing" if code == 1 else "app_check_failed", f"{app} not found, exit code {code}: {out}")
    code, out = ask("podman", "exec", box, "ldd", app)
    if "not found" in out:
        raise Failed("app_dependency_missing", out)


def launch(box, app):
    """Start Council and return its process once it is up. The lock is held only until then."""
    with open(RUNTIME / "council-launcher.lock", "w") as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:  # the other launcher opens Council, or says why it can't
            subprocess.run(["notify-send", "Council", "Council is already opening."], check=False)
            return None
        if running(app):
            return None
        prepare(box, app)
        out = open(os.memfd_create("out"), "w+b")
        try:
            p = subprocess.Popen(["distrobox", "enter", box, "--", app], stdin=subprocess.DEVNULL, stdout=out, stderr=out, start_new_session=True)
        except FileNotFoundError:
            raise Failed("distrobox_missing", "distrobox not found")
        end = time.monotonic() + READY
        while time.monotonic() < end:
            if p.poll() is not None:
                out.seek(0)
                raise Failed("app_exited_early", f"exit code {p.returncode}: {out.read(4000).decode(errors='replace')}")
            if running(app) and ready():
                return p
            time.sleep(.1)
        if running(app):
            show(f"Council is running but hasn't answered yet. Give it a moment. Details: {log('not ready')}")
            return p
        os.killpg(p.pid, signal.SIGKILL)
        p.wait()
        raise Failed("launch_failed", "Council didn't start")


def tell(reason, path):
    try:
        code = subprocess.run([sys.executable, str(HERE / "council-startup-dialog.py"), "--diagnostics", str(path), "--reason", reason]).returncode
    except OSError:
        code = 1
    if code in (0, 10):
        return code == 10
    text = f"Council didn't open. {reason.replace('_', ' ').capitalize()}. Details: {path}"
    show(text)
    return False


def show(text):
    print(text, file=sys.stderr)
    for tool in (["kdialog", "--error", text], ["zenity", "--error", "--text", text], ["notify-send", "Council", text]):
        try:
            if not subprocess.run(tool, stdin=subprocess.DEVNULL).returncode:
                break
        except OSError:
            continue


def main():
    p = argparse.ArgumentParser(allow_abbrev=False)
    p.add_argument("--box", required=True)
    p.add_argument("--app", required=True)
    a = p.parse_args()
    if not re.fullmatch(r"[A-Za-z0-9][\w.-]*", a.box) or not a.app.startswith("/"):
        p.error("a box name and an absolute path")
    while True:
        try:
            if not re.fullmatch(r"[\w./@+:,=-]+", a.app):
                raise Failed("invalid_arguments", "unsupported characters in the path")
            child = launch(a.box, a.app)
            return child.wait() if child else 0
        except Failed as e:
            reason, detail = e.args
        if not tell(reason, log(f"{reason}: {detail}")):
            return 1


sys.exit(main())
