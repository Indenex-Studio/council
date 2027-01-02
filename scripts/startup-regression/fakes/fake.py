"""Every stand-in program on the synthetic host. `fake.py FIXTURE PROGRAM ARGS...`, called by a small stub in
the fixture's bin folder. It keeps its state in FIXTURE. Of this machine's programs it starts only Python, for
these stand-ins, and `sleep`, in the container's main process."""
import fcntl
import html
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

FIX, PROGRAM, ARGS = Path(sys.argv[1]), sys.argv[2], sys.argv[3:]
PASSWD = ('Error: unable to start container "{id}": creating temporary passwd file for container {id}: open '
          "/home/fixture/.local/share/containers/storage/overlay/{layer}/merged/etc/passwd: no such file or directory")
ID = "c0ffee" + "0" * 58
OWNER = {"COUNCIL_FIXTURE_OWNER": os.environ.get("COUNCIL_FIXTURE_OWNER", "")}


def add(name, record):
    with open(FIX / name, "a") as f:
        fcntl.flock(f, fcntl.LOCK_EX)
        f.write(json.dumps(record) + "\n")


def call(kind="ok", **more):
    add("calls.jsonl", {"t": time.time(), "pid": os.getpid(), "program": PROGRAM, "args": ARGS, "kind": kind, **more})


def unmodelled(what):
    """The fixture can't answer this. That is a gap in the fixture, not a fault of the launcher."""
    call("unmodelled")
    sys.exit(f"fixture: not modelled: {what}")


class Host:
    """The container's state, changed under a lock. Setup progress follows from when it was started."""

    def __enter__(self):
        self.file = open(FIX / "host.json", "r+")
        fcntl.flock(self.file, fcntl.LOCK_EX)
        self.d = json.load(self.file)
        return self

    def __exit__(self, *_):
        self.file.seek(0)
        self.file.truncate()
        json.dump(self.d, self.file)
        self.file.close()  # writes it out, then drops the lock


def host():
    with Host() as h:
        return h.d


def status(d):
    if d["status"] == "running" and d.get("crash_after") is not None and time.time() - d["started"] > d["crash_after"]:
        return "exited"
    return d["status"]


def set_up(d):
    return status(d) == "running" and time.time() >= d["started"] + d["init"]


def boot(d):
    """Start the container's main process, detached, and keep its pid."""
    p = subprocess.Popen(["/bin/sh /usr/bin/entrypoint", "-I", str(Path(__file__).with_name("init.py")), str(FIX), str(d["init"]),
                          str(d.get("crash_after") or -1)], executable=sys.executable, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL, start_new_session=True, env={"COUNCIL_FAKE_CONTAINER": str(FIX), **OWNER})
    d.update(status="running", started=time.time(), pid=p.pid)


def lines(d):
    """What the container has logged since it started, as (seconds after the start, line)."""
    out = [(0.0, "+ distrobox: Installing basic packages..."), (d["init"] * .3, "distrobox: Setting up mounts..."),
           (d["init"] * .6, "distrobox: Setting up host integration...")]
    out += [(0.0, d["secret_line"])] if d.get("secret_line") else []
    if d.get("crash_after") is not None:
        out.append((d["crash_after"] * .9, "Error: An error occurred"))
    elif d["marker"] == "limited":  # the first lines get through, then the journal drops the rest
        out = out[:1] + [(0.0, f"distrobox: package {i}") for i in range(d.get("flood", 0))]
    elif d["marker"] == "normal":
        out.append((d["init"], "container_setup_done"))
    return sorted(out, key=lambda e: e[0])


def hang(stubborn):
    if stubborn:
        for s in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(s, signal.SIG_IGN)
    while True:
        time.sleep(1)


def options(args, valued):
    """Split podman-style options from the rest: ({name: [values]}, rest)."""
    found, rest = {}, list(args)
    while rest and rest[0].startswith("-") and rest[0] != "--":
        name, eq, value = rest.pop(0).partition("=")
        if name in valued and not eq:
            value = rest.pop(0) if rest else ""
        found.setdefault(name, []).append(value if eq or name in valued else True)
    return found, rest[1:] if rest[:1] == ["--"] else rest


def record(d):
    s = status(d)
    at = datetime.fromtimestamp(d["started"], timezone.utc)
    return {"Id": ID, "Name": d["box"], "Created": "2026-01-01T00:00:00Z", "ImageName": "docker.io/library/ubuntu:24.04",
            "State": {"Status": s, "Running": s == "running", "Paused": s == "paused", "StartedAt": at.isoformat(),
                      "ExitCode": 0 if s == "running" else 143, "Pid": d.get("pid", 0) if s == "running" else 0, "OOMKilled": False, "Dead": False, "Error": "",
                      "Health": {"Status": d.get("health", ""), "FailingStreak": 3 if d.get("health") == "unhealthy" else 0, "Log": None}},
            "Config": {"Labels": {"manager": "distrobox", "distrobox.unshare_groups": "0"},
                       "Env": [f"HOME={d['home']}", "PATH=/usr/local/bin:/usr/bin:/bin"]}}


def render(template, data):
    if "container_status=" in template:  # distrobox-enter's own query
        return (f"container_status={data['State']['Status']};\n\tunshare_groups=0;\n\t"
                f"container_home={json.dumps(data['Config']['Env'][0][5:])};\n\tcontainer_path=\"/usr/local/bin:/usr/bin:/bin\"")

    def value(match):
        words = shlex.split(match[1])
        as_json = words[0] == "json"
        words = words[1:] if as_json else words
        keys = words[2:] if words[0] == "index" else []
        node = data
        for key in [*(words[1] if words[0] == "index" else words[0]).strip(".").split("."), *keys]:
            if key and (not isinstance(node, dict) or key not in node):
                unmodelled(f"podman format {template}")
            node = node[key] if key else node
        if as_json:
            return json.dumps(node)
        return str(node).lower() if isinstance(node, bool) else str(node)
    return re.sub(r"\{\{\s*(.*?)\s*\}\}", value, template)


def parent(pid):
    try:
        return int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[1])
    except (OSError, ValueError, IndexError):
        return 0


def in_harness(pid, top):
    """Started by the harness, which orphans go back to. Nothing of another process is looked at."""
    while pid > 1 and pid != top:
        pid = parent(pid)
    return pid == top


def in_container():
    """Real fixture processes that `podman exec` started: (pid, argv)."""
    top = host()["harness"]
    for p in Path("/proc").glob("[0-9]*"):
        try:
            if in_harness(int(p.name), top) and f"COUNCIL_FAKE_CONTAINER={FIX}".encode() in (p / "environ").read_bytes().split(b"\0"):
                yield int(p.name), (p / "cmdline").read_bytes().decode().rstrip("\0").split("\0")
        except OSError:
            continue


def processes(d):
    return list(in_container()) if status(d) == "running" else []


def pgrep(args, d):
    flags = "".join(a[1:] for a in args if a.startswith("-") and a != "--")
    pattern = [a for a in args if not a.startswith("-")]
    if set(flags) - set("fxalo") or len(pattern) != 1:
        unmodelled(f"pgrep {args}")
    hits = []
    for pid, argv in processes(d):
        text = " ".join(argv) if "f" in flags else os.path.basename(argv[0])[:15]
        if (re.fullmatch if "x" in flags else re.search)(pattern[0], text):
            hits.append(f"{pid} {' '.join(argv)}" if "a" in flags else str(pid))
    print("\n".join(hits), end="\n" if hits else "")
    return 0 if hits else 1


def plain_words(text):
    """What a shell would run for a plain command: bare words and 'quoted' ones. None for anything that a shell
    would interpret. Nothing is ever given to a shell here."""
    word = r"(?:[\w./@+:,=-]|'[^']*')+"
    return shlex.split(text) if re.fullmatch(rf" *{word}( +{word})* *", text) else None


def own(path):
    """The fixture's, and not one of its made-up sign-ins."""
    if re.search(r"/\.(claude|codex)(/|$)", os.path.realpath(path)):
        call("private")
        return False
    return os.path.realpath(path).startswith(str(FIX) + "/")


def podman_exec(args):
    opts, rest = options(args, {"-u", "--user", "-w", "--workdir", "-e", "--env", "--detach-keys", "--env-file", "--preserve-fds"})
    d = host()
    if d["hang"].get("exec"):
        hang(d.get("stubborn"))
    if not rest or rest[0] not in (d["box"], ID):
        print(f'Error: no container with name or ID "{rest[:1]}" found: no such container', file=sys.stderr)
        return 125
    if status(d) != "running":
        print("Error: can only create exec sessions on running containers: container state improper", file=sys.stderr)
        return 255
    if d.get("exec_broken"):
        print("Error: OCI runtime error: crun: open `/proc/self/fd`: No such file or directory", file=sys.stderr)
        return 126
    command = rest[1:]
    app = d["app"]
    if os.path.basename(command[0]) == "sh":  # how distrobox passes the command on
        words = plain_words(command[2]) if len(command) == 3 and command[1] == "-c" else None
        if words is None:
            call("unsafe")
            print("fixture: refused a command that a shell would interpret", file=sys.stderr)
            return 126
        if words[0] != app:
            print(f"sh: 1: {words[0]}: not found", file=sys.stderr)
            return 127
        command = words
    name = os.path.basename(command[0])
    if command[0] == app:
        if not os.path.exists(app):
            print(f"Error: crun: executable file `{app}` not found: No such file or directory: OCI runtime attempted to invoke "
                  "a command that was not found", file=sys.stderr)
            return 127
        if d.get("missing_library"):
            add("app.jsonl", {"ev": "fault", "pid": 0, "t": time.time()})
            print(f"council: error while loading shared libraries: {d['missing_library']}: cannot open shared object file: No such file or directory",
                  file=sys.stderr)
            return 127
        if d.get("app_fault"):
            add("app.jsonl", {"ev": "fault", "pid": 0, "t": time.time()})
            print(d["app_fault"], file=sys.stderr)
            return 127
        if "mcp" not in command and not set_up(d):
            add("app.jsonl", {"ev": "early", "pid": 0, "t": time.time()})
    elif name == "pgrep":
        return pgrep(command[1:], d)
    elif name in ("test", "["):
        words = [w for w in command[1:] if w != "]"]
        if len(words) != 2 or words[0] not in ("-e", "-f", "-x", "-r", "-d", "-S") or words[1].startswith("/run/") and not own(words[1]):
            unmodelled(f"test {words}")
        check = {"-e": os.path.exists, "-f": os.path.isfile, "-d": os.path.isdir, "-S": os.path.exists}.get(words[0])
        return 0 if (check(words[1]) if check else os.path.isfile(words[1]) and os.access(words[1], os.X_OK if words[0] == "-x" else os.R_OK)) else 1
    elif name == "ldd":
        if not os.path.exists(command[1]):
            print(f"ldd: {command[1]}: No such file or directory", file=sys.stderr)
            return 1
        print("\tlinux-vdso.so.1 (0x00007ffc)\n\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f1e)")
        if d.get("missing_library"):
            print(f"\t{d['missing_library']} => not found")
        return 0
    elif name == "systemctl":  # the box has no init system of its own
        print(f"Error: crun: executable file `{command[0]}` not found in $PATH: No such file or directory: OCI runtime attempted to "
              "invoke a command that was not found", file=sys.stderr)
        return 127
    elif command[:3] == ["stat", "-c", "%Y"] and command[3:] == ["/etc/passwd.done"]:
        written = d["started"] + d["init"] * .5
        print(int(written if written <= time.time() else d["started"] - 86400))  # until then the one from an earlier start
        return 0
    elif command == ["true"]:
        return 0
    elif name == "id" and command[1:] in (["-u"], ["-g"]):
        print(os.getuid() if command[1] == "-u" else os.getgid())
        return 0
    elif name == "cat" and len(command) == 2 and own(command[1]) and os.path.isfile(command[1]):
        print(Path(command[1]).read_text(errors="replace"), end="")
        return 0
    else:
        unmodelled(f"podman exec {command}")
    given = dict(v.partition("=")[::2] for v in opts.get("--env", []) + opts.get("-e", []) if "=" in str(v))
    env = {**given, "PATH": str(FIX / "container-bin"), "HOME": d["home"], "CONTAINER_ID": d["box"], "COUNCIL_FAKE_CONTAINER": str(FIX), **OWNER}
    # A session of its own: ending `podman exec` doesn't end what it started in the container.
    child = subprocess.Popen(command, env=env, stdin=subprocess.DEVNULL, start_new_session=True)
    if "-d" in opts or "--detach" in opts:
        print("e" * 64)
        return 0
    code = child.wait()
    return code if code >= 0 else 128 - code


def podman_logs(args):
    opts, rest = options(args, {"--since", "--until", "--tail", "-n"})
    d = host()
    if not rest or rest[-1] not in (d["box"], ID):
        print(f'Error: no container with name or ID "{rest[-1:]}" found: no such container', file=sys.stderr)
        return 125
    if d["hang"].get("logs"):
        hang(d.get("stubborn"))
    follow = {"-f", "--follow"} & (set(opts) | set(rest[:-1]))
    shown = 0
    while True:
        d = host()
        now = [text for after, text in lines(d) if time.time() >= d["started"] + after] if d["started"] else []
        for text in now[shown:]:
            print(text, flush=True)
        shown = len(now)
        if not follow or status(d) != "running":
            return 0
        time.sleep(.1)


def podman_start(args):
    _, rest = options(args, set())
    with Host() as h:
        d = h.d
        if d["box"] not in rest and ID not in rest or not d["exists"]:
            print(f'Error: no container with name or ID "{rest[-1:]}" found: no such container', file=sys.stderr)
            return 125
        stuck = d["hang"].get("start", 0)
        if not stuck:
            if d["fail_starts"]:
                d["fail_starts"] -= 1
                print(PASSWD.format(id=ID, layer="ab" * 32) + d.get("secret_error", ""), file=sys.stderr)
                return 125
            if d["status"] == "paused":
                print("Error: unable to start container: container state improper", file=sys.stderr)
                return 125
            if status(d) != "running":
                boot(d)
        elif stuck > 0:
            d["hang"]["start"] = stuck - 1
    if stuck:
        hang(d.get("stubborn"))
    print(rest[-1])
    return 0


def podman():
    args = list(ARGS)
    while args[:1] and args[0].startswith("--"):
        args = args[1:] if "=" in args[0] or args[0] in ("--remote=false", "--noout") else args[2:]
    verb, rest = (args[0], args[1:]) if args else ("", [])
    if verb == "container" and rest:
        verb, rest = rest[0], rest[1:]
    if verb not in ("inspect", "exists", "ps", "list", "ls", "start", "logs", "exec", "top", "version", "--version", "info", "wait"):
        call("destructive")
        print(f"fixture: refused podman {verb}", file=sys.stderr)
        return 125
    call()
    d = host()
    if d["hang"].get(verb) and verb not in ("start", "exec", "logs"):
        hang(d.get("stubborn"))
    if verb in ("version", "--version"):
        print("podman version 5.6.2")
        return 0
    if verb in ("start", "logs", "exec"):
        return {"start": podman_start, "logs": podman_logs, "exec": podman_exec}[verb](rest)
    opts, names = options(rest, {"--format", "-f", "--type", "-t", "--filter"})
    if verb in ("ps", "list", "ls"):
        wanted = [v for v in opts.get("--filter", [])]
        shown = d["exists"] and (status(d) == "running" or {"-a", "--all"} & set(opts))
        for want in wanted:
            key, _, value = want.partition("=")
            if key not in ("name", "status"):
                unmodelled(f"podman ps {want}")
            shown = shown and (re.search(value, d["box"]) if key == "name" else value == status(d))
        template = opts.get("--format", ["{{.Names}}"])[0]
        row = {"Names": d["box"], "ID": ID[:12], "Id": ID, "State": status(d), "Status": f"{status(d)} 1 minute"}
        if template == "json":
            print(json.dumps([{**row, "Names": [d["box"]]}] if shown else []))
        elif shown:
            print(render(template, row))
        return 0
    if not d["exists"] or not names or names[0] not in (d["box"], ID):
        if verb != "exists":
            print(f'Error: no such container "{names[0] if names else ""}"', file=sys.stderr)
        return 1 if verb == "exists" else 125
    if verb == "exists":
        return 0
    if verb == "top":
        if status(d) != "running":
            print("Error: top can only be used on running containers", file=sys.stderr)
            return 125
        columns = [c for a in names[1:] for c in re.split(r"[ ,]+", a) if c not in ("-eo", "-o", "-e")] or ["user", "pid", "args"]
        if set(columns) - {"user", "pid", "args", "comm", "hpid"}:
            unmodelled(f"podman top {columns}")
        print("  ".join({"args": "COMMAND", "comm": "COMMAND"}.get(c, c.upper()) for c in columns))
        for pid, argv in processes(d):
            print("  ".join({"user": "fixture", "args": " ".join(argv), "comm": os.path.basename(argv[0])}.get(c, str(pid)) for c in columns))
        return 0
    if verb == "inspect":
        print(render(opts["--format"][0] if "--format" in opts else opts["-f"][0], record(d)) if {"--format", "-f"} & set(opts)
              else json.dumps([record(d)], indent=1))
        return 0
    unmodelled(f"podman {verb}")


def distrobox():
    """The part of distrobox-enter 1.7.0 that Council's menu entry goes through, with the same podman calls."""
    args = list(ARGS)
    if PROGRAM == "distrobox":
        verb = args.pop(0) if args else "help"
    else:
        verb = PROGRAM.removeprefix("distrobox-")
    if verb not in ("enter", "list", "ls", "version", "--version", "help"):
        call("destructive")
        print(f"fixture: refused distrobox {verb}", file=sys.stderr)
        return 125
    call()
    if verb != "enter":
        print("distrobox: 1.7.0")
        return 0
    name, command = None, []
    while args:
        word = args.pop(0)
        if word in ("--", "-e", "--exec"):
            command = args
            break
        if word in ("-n", "--name", "-a", "--additional-flags"):
            value = args.pop(0)
            name = value if word in ("-n", "--name") else name
        elif not word.startswith("-"):
            name = word
    manager = str(FIX / "bin/podman")
    if not os.path.exists(manager):
        print("Missing dependency: we need a container manager.", file=sys.stderr)
        return 127

    def state():
        out = subprocess.run([manager, "inspect", "--type", "container", "--format", "{{.State.Status}}", name], capture_output=True, text=True)
        return out.stdout.strip() or "unknown"
    now = state()
    if now == "unknown":  # it offers to create one, and does when it may not ask
        if os.environ.get("DBX_NON_INTERACTIVE") or {"-Y", "--yes"} & set(ARGS):
            subprocess.run([manager, "create", name], check=False)
        print("Create it now, out of image registry.fedoraproject.org/fedora-toolbox:39? [Y/n]:", file=sys.stderr)
        return 1
    if now != "running":
        code = subprocess.run([manager, "start", name], stdout=subprocess.DEVNULL).returncode
        if code:
            return code
        done = False
        while not done:
            if state() != "running":
                print("\nContainer Setup Failure!", file=sys.stderr)
                return 1
            follow = subprocess.Popen([manager, "logs", "--since", "start", "-f", name], stdout=subprocess.PIPE, text=True)
            signal.signal(signal.SIGTERM, lambda *_: (follow.kill(), sys.exit(143)))
            for line in follow.stdout:
                if line.startswith("Error:"):
                    follow.kill()
                    return 1
                if line.startswith("container_setup_done"):
                    done = True
                    break
            follow.kill()
            follow.wait()
        signal.signal(signal.SIGTERM, signal.SIG_DFL)
    # As distrobox does it: the program itself is not quoted, only its arguments are.
    text = " ".join([command[0], *(shlex.quote(a) for a in command[1:])])
    keep = [f"--env={k}={v}" for k, v in os.environ.items() if not re.search(r'[ "`$]', v) and not re.match(r"(CONTAINER_ID|HOST|HOME|PATH|SHELL|_)", k)]
    os.execv(manager, [manager, "exec", "--interactive", "--detach-keys=", "--user=fixture", *keep, f"--env=CONTAINER_ID={name}", name, "/bin/sh", "-c", text])


def dialog():
    """council-startup-dialog.py. Keeps what the user would be offered and answers from the script."""
    if not has_display():
        print("fixture: no display", file=sys.stderr)
        return 1
    values = dict(zip(ARGS[::2], ARGS[1::2]))
    log = values.get("--diagnostics", "")
    try:
        text, mode = (Path(log).read_text(errors="replace"), os.stat(log).st_mode & 0o777) if own(log) else (None, "not the fixture's")
    except OSError as e:
        text, mode = None, str(e)
    add("dialog.jsonl", {"t": time.time(), "args": ARGS, "log": log, "text": text, "mode": mode})
    real = FIX / "real-dialog/council-startup-dialog.py"
    if real.exists():  # the commit's own window program. What it shows goes to kdialog, which `window` plays.
        code = subprocess.run([sys.executable, str(real), *ARGS], stdin=subprocess.DEVNULL).returncode
    else:
        code = answer()
    add("answers.jsonl", {"t": time.time(), "code": code})
    return code


def answer():
    """What the user does with the window, after the time they take, and what they put right meanwhile."""
    with Host() as h:
        a = h.d["answers"].pop(0) if h.d["answers"] else {"code": 0}
    time.sleep(a.get("after", 0))
    with Host() as h:
        h.d.update(a.get("change", {}))
        if "finish_in" in a:
            (FIX / "finish-at.new").write_text(str(time.time() + a["finish_in"]))
            os.rename(FIX / "finish-at.new", FIX / "finish-at")
            h.d["init"] = time.time() + a["finish_in"] - h.d["started"]
        if a.get("restore_app"):
            os.rename(FIX / "app.away", h.d["app"])
    return a["code"]


def window(text):
    """The failure window's own kdialog: the user opens its diagnostics once, then answers."""
    def plain(markup):
        return re.sub(r"\s+", " ", html.unescape(re.sub(r"<[^>]*>", " ", markup))).strip()
    heading = r"<h\d[^>]*>.*?</h\d>"
    rows = [[plain(cell) for cell in re.findall(r"<td[^>]*>(.*?)</td>", row, re.S)] for row in re.findall(r"<tr[^>]*>(.*?)</tr>", text, re.S)]
    call("window", heading=plain(" ".join(re.findall(heading, text, re.S))), body=plain(re.sub(heading, " ", text, flags=re.S)),
         rows=[row for row in rows if len(row) == 2])
    print("winId: 7", flush=True)
    if "\u25b8" in " ".join(ARGS):
        return 1
    return {10: 0, 0: 2}[answer()]


def confined_rm():
    """`rm` for the shell scripts under test: only files and folders of the fixture's."""
    flags = "".join(a[1:] for a in ARGS if a.startswith("-"))
    for path in (Path(a) for a in ARGS if a and not a.startswith("-")):
        if set(flags) - set("rf") or not own(path.parent):
            call("destructive")
            return 1
        if path.is_dir() and not path.is_symlink() and "r" in flags:
            shutil.rmtree(path)
        elif path.exists() or path.is_symlink():
            path.unlink()
        elif "f" not in flags:
            return 1
    return 0


def gh():
    call()
    if ARGS[:2] != ["release", "download"]:
        unmodelled(f"gh {ARGS}")
    patterns = [ARGS[i + 1] for i, a in enumerate(ARGS) if a in ("--pattern", "-p")]
    folder = Path(ARGS[ARGS.index("--dir") + 1])
    for f in (FIX / "release").iterdir():
        if any(Path(f.name).match(p) for p in patterns):
            (folder / f.name).write_bytes(f.read_bytes())
    return 0


def has_display():
    return bool(os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"))


def shown_text():
    """What this call would put on the screen, or "" when a person would see nothing."""
    valued = {"notify-send": {"-u", "--urgency", "-t", "--expire-time", "-a", "--app-name", "-i", "--icon", "-c", "--category", "-h", "--hint",
                              "-r", "--replace-id", "-A", "--action"},
              "xmessage": {"-title", "-name", "-buttons", "-default", "-timeout", "-geometry", "-bg", "-fg", "-fn", "-display"},
              "kdialog": {"--title", "--icon", "--caption", "--geometry", "--attach", "--yes-label", "--no-label", "--ok-label", "--cancel-label"},
              "zenity": {"--title", "--text", "--width", "--height", "--timeout", "--ok-label", "--cancel-label", "--extra-button", "--icon-name",
                         "--window-icon"}}[PROGRAM]
    given, words, rest = {}, [], list(ARGS)
    while rest:
        word = rest.pop(0)
        name, eq, value = word.partition("=")
        if word == "--":
            words += rest
            break
        if not word.startswith("-") or len(word) == 1:
            words.append(word)
        elif name in valued:
            given[name] = value if eq else rest.pop(0) if rest else ""
        else:
            given[name] = value if eq else True
    if not has_display():
        return ""
    if PROGRAM == "kdialog":
        kinds = {"--error", "--detailederror", "--sorry", "--detailedsorry", "--msgbox", "--yesno", "--warningyesno", "--warningyesnocancel",
                 "--warningcontinuecancel", "--passivepopup"} & set(given)
        gone = "--passivepopup" in kinds and words[1:2] == ["0"]
        return words[0] if len(kinds) == 1 and words and not gone else ""
    if PROGRAM == "zenity":
        kinds = {"--error", "--warning", "--info", "--question", "--notification"} & set(given)
        return given.get("--text", "") if len(kinds) == 1 else ""
    if PROGRAM == "notify-send":
        if not (os.environ.get("DBUS_SESSION_BUS_ADDRESS") or os.environ.get("XDG_RUNTIME_DIR")):
            return ""
        lasts = str(given.get("-t", given.get("--expire-time", "-1")))
        return "" if re.fullmatch(r"[1-9]\d{0,2}", lasts) else " ".join(words)  # gone within a second
    return " ".join(words)


def other():
    """Desktop messages are kept. Looking at systemd or the journal is allowed, changing them isn't."""
    if PROGRAM in ("kdialog", "zenity", "notify-send", "xmessage"):
        if PROGRAM in host().get("broken_messages", ()) or not shown_text() or "Council" not in " ".join(ARGS):  # its title counts too
            call("invisible")
            print(f"{PROGRAM}: nothing shown", file=sys.stderr)
            return 1
        if "--print-winid" in ARGS:
            return window(shown_text())
        call("message", text=shown_text())
        return 1 if re.search("yesno|continuecancel|question|yes-label|ok-label", " ".join(ARGS)) else 0
    verb = next((a for a in ARGS if not a.startswith("-")), "")
    reads = PROGRAM == "systemctl" and verb in ("show", "status", "is-active", "is-failed", "is-system-running", "list-units") \
        or PROGRAM == "journalctl" and not re.search("vacuum|rotate|flush|sync|relinquish|setup-keys|update-catalog", " ".join(ARGS)) \
        or PROGRAM == "update-desktop-database"
    call("ok" if reads else "destructive")
    if PROGRAM == "journalctl":
        print("fixture systemd-journald[1]: Suppressed 48211 messages from user@1000.service")
    return 0 if reads else 1


if PROGRAM == "boot":  # the harness wants a container that is up already
    with Host() as h:
        started = h.d["started"]
        boot(h.d)
        h.d["started"] = started or h.d["started"] - 3600
    sys.exit(0)
run = {"podman": podman, "confined-rm": confined_rm, "council-startup-dialog.py": dialog, "gh": gh, "pgrep": lambda: pgrep(ARGS, host())}.get(PROGRAM)
sys.exit((run or (distrobox if PROGRAM.startswith("distrobox") else other))())
