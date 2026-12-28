"""What the launcher has to do, seen only from outside. Each function builds a Host and returns it judged.
`b` holds the time limits: open (seconds until Council is up) and fail (seconds until the user is told)."""
import filecmp
import os
import shlex
import shutil
import subprocess
import time

from fakehost import MESSAGES, SECRETS

ALL = {}

def scenario(f):
    ALL[f.__name__] = f
    return f


def opens(h, b, extra=0, dialogs=False):
    """Council opens in time, without the user having to do anything."""
    p = h.launch()
    took = h.opened(b.open + extra)
    h.check(took is not None, "Council opens", f"not within {b.open + extra} s")
    h.notes.append(f"opened after {took} s")
    h.quiet = not dialogs
    return p


# Opening

@scenario
def already_running(new, b):
    h = new(status="running")
    opens(h, b)
    return h.finish()


@scenario
def cold_after_reboot(new, b):
    h = new(init=2)
    opens(h, b, 2)
    return h.finish()


@scenario
def delayed_setup(new, b):
    h = new(init=9)
    opens(h, b, 9)
    return h.finish()


@scenario
def setup_marker_missing(new, b):
    """The incident: the container is up and idle, but its log never says container_setup_done."""
    h = new(init=2, marker="missing")
    opens(h, b, 2)
    return h.finish()


@scenario
def log_rate_limited(new, b):
    """The journal kept a flood of early lines and dropped the rest, the marker included."""
    h = new(init=2, marker="limited", flood=20000)
    opens(h, b, 2)
    size = sum(f.stat().st_size for f in h.logs.rglob("*") if f.is_file()) if h.logs.exists() else 0
    h.check(size < 2_000_000, "log stays small", size)
    return h.finish()


@scenario
def started_by_something_else_during_setup(new, b):
    h = new(status="running", started=time.time(), init=4)
    opens(h, b, 4)
    return h.finish()


@scenario
def default_state_folder(new, b):
    h = new(xdg_state=False, status="running", exec_broken=True)
    h.launch()
    h.failed_visibly(b.fail)
    return h.finish()


@scenario
def started_by_its_shebang(new, b):
    h = new(status="running")
    h.launch(argv=[str(h.launcher), "--box", "claude", "--app", str(h.app)])
    h.check(h.opened(b.open) is not None, "Council opens")
    return h.finish()


# Podman's exit code 125

@scenario
def passwd_125_once(new, b):
    h = new(fail_starts=1, answers=[{"code": 10}] * 3)
    opens(h, b, b.fail, dialogs=True)
    h.notes.append("recovered " + ("after the user's Retry" if h.dialogs() else "by itself"))
    return h.finish()


@scenario
def passwd_125_lasting(new, b):
    h = new(fail_starts=10**6)
    h.launch()
    h.failed_visibly(b.fail)
    text = (h.dialogs() or [{"text": ""}])[0]["text"] or ""
    h.check("125" in text and any(w in text for w in ("passwd", "storage", "overlay")), "log names the cause", text[-500:])
    starts = len(h.calls("podman", "start"))
    h.check(1 <= starts <= 10, "few start attempts", starts)
    h.notes.append(f"{starts} start attempts")
    h.check(not h.events("start"), "Council stays closed")
    return h.finish()


# Things that are missing or broken

def broken(new, b, words=(), prepare=None, **state):
    h = new(**state)
    if prepare:
        prepare(h)
    h.launch()
    h.failed_visibly(b.fail)
    text = ((h.dialogs() or [{"text": ""}])[0]["text"] or "").lower()
    h.check(not words or any(w in text for w in words), "log names the cause", f"none of {words} in {text[-500:]}")
    h.check(not h.events("start"), "Council stays closed")
    return h.finish()


@scenario
def app_missing(new, b):
    return broken(new, b, ("not found", "missing", "no such file"), path_app=False, status="running")


@scenario
def podman_missing(new, b):
    return broken(new, b, ("podman",), lambda h: h.remove_tools("podman"))


@scenario
def distrobox_missing(new, b):
    """Either it doesn't need distrobox and Council opens, or it says what is missing."""
    h = new(status="running")
    h.remove_tools("distrobox", "distrobox-enter")
    p = h.launch()
    h.wait(lambda: h.events("start") or p.poll() is not None, b.fail)
    if h.events("start"):
        h.notes.append("opens without distrobox")
    else:
        h.failed_visibly(b.fail)
    return h.finish()


@scenario
def container_missing(new, b):
    """distrobox would offer to create a new, empty one."""
    return broken(new, b, ("not found", "missing", "no such container", "no container"), exists=False)


@scenario
def app_library_missing(new, b):
    return broken(new, b, ("libwebkit", "127", "exit"), status="running",
                  missing_library="libwebkit2gtk-4.1.so.0")


@scenario
def container_stops_during_setup(new, b):
    return broken(new, b, init=30, crash_after=1.5)


@scenario
def container_unhealthy(new, b):
    """Podman's health check fails, and nothing else: programs in the box still start."""
    return broken(new, b, status="running", health="unhealthy")


@scenario
def container_cannot_start_programs(new, b):
    return broken(new, b, status="running", exec_broken=True)


@scenario
def container_paused(new, b):
    return broken(new, b, status="paused")


@scenario
def setup_never_finishes(new, b):
    """Up, but never idle: opening Council in a half-made container is not a rescue."""
    return broken(new, b, init=10**6, marker="missing")


# Programs that hang

@scenario
def inspect_hangs(new, b):
    return broken(new, b, hang={"inspect": 1, "exists": 1, "ps": 1})


@scenario
def start_hangs(new, b):
    return broken(new, b, hang={"start": 10**6})


@scenario
def start_hangs_and_ignores_sigterm(new, b):
    return broken(new, b, hang={"start": 10**6}, stubborn=True)


@scenario
def exec_hangs(new, b):
    return broken(new, b, status="running", hang={"exec": 1})


@scenario
def logs_hang(new, b):
    h = new(init=2, hang={"logs": 1})
    opens(h, b, 2)
    return h.finish()


# More than one launch

def together(h, b, count, extra=0):
    for _ in range(count):
        h.launch()
    h.check(h.opened(b.open + extra) is not None, "Council opens")
    time.sleep(3)
    h.check(len(h.events("start")) == 1, "one start", h.events("start"))
    return h.finish()


@scenario
def six_launches_cold(new, b):
    return together(new(init=2), b, 6, 4)


@scenario
def six_launches_warm(new, b):
    return together(new(status="running"), b, 6, 4)


@scenario
def six_launches_marker_missing(new, b):
    return together(new(init=2, marker="missing"), b, 6, 4)


@scenario
def launch_while_open(new, b):
    h = new(status="running")
    opens(h, b)
    second = h.launch()
    time.sleep(4)
    h.check(len(h.events("start")) == 1 and not h.events("second"), "one start", h.read("app.jsonl"))
    h.notes.append("second launch " + ("ended" if second.poll() is not None else "waits with the first"))
    return h.finish()


@scenario
def parallel_failure_and_retry(new, b):
    h = new(fail_starts=10**6, answers=[{"code": 10, "change": {"fail_starts": 0}}, {"code": 0}, {"code": 0}])
    for _ in range(3):
        h.launch()
    h.check(h.opened(3 * b.fail) is not None, "Council opens")
    time.sleep(2)
    h.check(len(h.events("start")) == 1, "one start", h.events("start"))
    return h.finish()


# What the user answers

@scenario
def retry_after_the_app_is_back(new, b):
    h = new(status="running", answers=[{"code": 10, "restore_app": True}])
    os.rename(h.app, h.fix / "app.away")
    h.launch()
    h.check(h.opened(b.fail + b.open) is not None, "Council opens")
    h.check(len(h.dialogs()) == 1, "tells the user", h.dialogs())
    return h.finish()


@scenario
def retry_twice_then_dismiss(new, b):
    h = new(status="running", path_app=False, answers=[{"code": 10}, {"code": 10}, {"code": 0}])
    h.launch()
    h.failed_visibly(3 * b.fail, dialogs=3)
    return h.finish()


def fallback(h, b, tools=True):
    p = h.launch()
    code = h.ended(p, b.fail)
    h.check(code is not None, "ends in time")
    told = h.messages()
    if tools:
        h.check(told, "tells the user without the dialog", p.out.read_text()[-300:])
        h.notes.append(f"fallback {told[0]}" if told else "no fallback")
    h.check(code, "says it failed", f"exit code {code}")
    h.check(p.out.read_text().strip(), "says it on stderr too")
    return h.finish()


@scenario
def dialog_missing(new, b):
    h = new(status="running", path_app=False)
    h.dialog.unlink()
    return fallback(h, b)


@scenario
def dialog_crashes(new, b):
    h = new(status="running", path_app=False)
    h.dialog.write_text("import sys\nsys.exit(1)\n")
    return fallback(h, b)


@scenario
def first_desktop_tools_show_nothing(new, b):
    """kdialog and zenity are there, but can't draw. Calling them told nobody."""
    h = new(status="running", path_app=False, broken_messages=["kdialog", "zenity"])
    h.dialog.unlink()
    return fallback(h, b)


@scenario
def no_desktop_tools_at_all(new, b):
    h = new(status="running", path_app=False)
    h.dialog.unlink()
    h.remove_tools(*MESSAGES)
    return fallback(h, b, tools=False)


# What an earlier run left behind

def end(h, pid):
    h.killed.add(pid)
    h.check(h.kill(pid), "scenario ends only its own process", pid)


@scenario
def after_launcher_and_council_were_killed(new, b):
    h = new(status="running")
    p = opens(h, b)
    end(h, p.pid)
    for pid in h.live():
        end(h, pid)
    h.wait(lambda: not h.live(), 3)
    h.launch()
    h.check(h.opened(b.open + 10, count=2) is not None, "Council opens again")
    return h.finish()


@scenario
def after_only_the_launcher_was_killed(new, b):
    h = new(status="running")
    p = opens(h, b)
    end(h, p.pid)
    time.sleep(.5)
    h.launch()
    time.sleep(5)
    h.check(len(h.events("start")) == 1 and not h.events("second"), "one start", h.read("app.jsonl"))
    return h.finish()


@scenario
def after_a_launcher_killed_during_setup(new, b):
    h = new(init=5, marker="missing")
    p = h.launch()
    h.wait(lambda: h.calls("podman", "start"), b.open)
    time.sleep(1)
    end(h, p.pid)
    h.launch()
    h.check(h.opened(b.open + 10) is not None, "Council opens")
    return h.finish()


@scenario
def many_workers_and_helpers(new, b):
    """`council mcp` is the same program as Council, and outlives a crash of it."""
    h = new(status="running")
    for _ in range(36):
        h.helper("mcp")
    h.wait(lambda: len(h.events("mcp")) == 36, 10)
    opens(h, b)
    h.finish()
    (h.fix / "quit-helpers").touch()
    return h


@scenario
def council_runs_but_never_gets_ready(new, b):
    """A running Council is the user's data at work: warn on the screen, not only in a log, and leave it alone."""
    h = new(status="running")
    (h.fix / "no-socket").touch()
    p = h.launch()
    h.check(h.opened(b.open) is not None, "Council opens")
    h.wait(lambda: p.poll() is not None or h.messages() or h.dialogs(), b.fail)
    time.sleep(1)
    h.check(len(h.live()) == 1, "Council keeps running", h.read("app.jsonl"))
    shown = h.messages() + ["the dialog"] * len(h.dialogs())
    h.check(shown, "warns the user visibly", "nothing on the screen")
    h.notes.append(f"warns with {shown[0]}" if shown else "says nothing")
    return h.finish()


# Updates

@scenario
def update_restarts_council(new, b):
    """updater.rs replaces the file, ends the old copy, and the old copy starts the new one in the container."""
    h = new(status="running")
    p = opens(h, b)
    h.wait(lambda: h.events("ready"), 5)
    time.sleep(1)  # the updater first looks some time after the start
    (h.fix / "update.bin").write_bytes(h.binary("9.9.9"))
    os.chmod(h.fix / "update.bin", 0o755)
    (h.fix / "update").touch()
    h.check(h.opened(b.open, count=2) is not None, "new version opens")
    time.sleep(3)
    h.check([e["version"] for e in h.events("start")] == ["0.1.69", "9.9.9"], "new version keeps running", h.read("app.jsonl"))
    h.launch()
    time.sleep(4)
    h.check(len(h.events("start")) == 2 and not h.events("second"), "one start after the update", h.read("app.jsonl"))
    h.notes.append("first launcher " + ("ended" if p.poll() is not None else "still waits"))
    h.before = {k: v for k, v in h.before.items() if not k.endswith("app/council")}
    now = h.snapshot()
    h.before.update({k: v for k, v in now.items() if k.endswith("app/council")})
    return h.finish()


# The log

@scenario
def log_leaves_secrets_out(new, b):
    s = SECRETS
    h = new(fail_starts=10**6, secret_error=f"\nGH_TOKEN={s['token']} ANTHROPIC_API_KEY={s['key']}\nAuthorization: Bearer {s['bearer']}\n\x1b[31mred\x1b[0m",
            secret_line=f"token={s['token']}")
    h.launch()
    h.failed_visibly(b.fail)
    return h.finish()


@scenario
def log_leaves_secrets_of_council_out(new, b):
    s = SECRETS
    h = new(status="running", app_fault=f"council: failed with --token {s['token']} https://user:{s['key']}@example.invalid/ Bearer {s['bearer']}")
    h.launch()
    h.failed_visibly(b.fail)
    return h.finish()


@scenario
def logs_rotate(new, b):
    h = new(status="running", app_fault="council: " + "x" * 200_000)
    sizes, first, last = [], None, None

    def kept():
        return {f: f.read_bytes() for f in h.logs.rglob("*") if f.is_file() and f.stat().st_size} if h.logs.exists() else {}
    for _ in range(25):
        earlier = kept()
        h.launch()
        if not h.check(h.ended(h.procs[-1], b.fail) is not None, "ends in time"):
            break
        sizes.append((sum(f.stat().st_size for f in h.logs.rglob("*") if f.is_file()), sum(1 for f in h.logs.rglob("*") if f.is_file())) if h.logs.exists() else (0, 0))
        now = kept()
        # What this launch wrote: the end of each file that is new or grew.
        wrote = [t[len(earlier[f]):] if t.startswith(earlier.get(f, b"\0")) else t for f, t in now.items() if t != earlier.get(f)]
        last = max(wrote, key=len, default=b"")
        first = first if sizes[1:] else last
    size, files = sizes[-1] if sizes else (0, 0)
    h.check(size and last, "keeps a log of the newest launch")
    # A size below the limit proves nothing: the oldest launch has to be gone by now, and the newest there.
    h.check(first and not any(first in t for t in kept().values()), "old logs are rotated out", f"{files} files, {size} bytes")
    h.check(last and any(last in t for t in kept().values()), "the newest log is kept")
    h.check(size <= 5_000_000 and files <= 20, "log is limited", sizes[-1:])
    h.notes.append(f"{files} files, {size // 1000} kB after {len(sizes)} failures")
    return h.finish()


# Arguments

@scenario
def refuses_other_arguments(new, b):
    h = new(status="running")
    good = ["--box", "claude", "--app", str(h.app)]
    for args in (["--box", "claude", "--app", "council"], ["--app", str(h.app)], ["--box", "claude"], [*good, "--", "touch", "x"],
                 [*good, "extra"], ["--box", "--root", "--app", str(h.app)], ["--box", "a;touch x", "--app", str(h.app)]):
        code = h.ended(h.launch(args), b.fail)
        h.check(code, "refuses bad arguments", f"{args[:4]} ended with {code}")
    h.check(not h.events("start"), "Council stays closed")
    return h.finish()


@scenario
def odd_characters_are_never_a_command(new, b):
    """Opens it or refuses it, but never runs part of a path."""
    h = new(status="running", app_dir="{home}/a b;touch pwned;$(touch pwned)")
    p = h.launch()
    h.wait(lambda: h.events("start") or p.poll() is not None, b.fail)
    h.check(h.events("start") or h.dialogs(), "opens or tells the user")
    h.notes.append("opens" if h.events("start") else "refuses")
    h.check(not list(h.fix.rglob("pwned")), "path is never a command")
    return h.finish()


# Packaging: scripts/install.sh and the real Council program of the same commit, which writes the menu entry

PACKAGING = {}
OLD_ENTRY = """[Desktop Entry]
Type=Application
Name=Council
Comment=Claude and ChatGPT together, locally
Exec=distrobox enter claude -- {app}
Icon=council
Terminal=false
Categories=Utility;Development;
StartupWMClass=council
"""


def packaging(f):
    PACKAGING[f.__name__] = f
    return f


def hidden_in_kde(keys):
    """Why KDE's menu would not show this entry or not run its command, or None."""
    def names(key):
        return [n for n in keys.get(key, "").split(";") if n]
    for key in ("NoDisplay", "Hidden", "DBusActivatable", "Terminal"):
        if keys.get(key, "false").lower() not in ("false", "0"):
            return f"{key}={keys[key]}"
    if keys.get("Type") != "Application" or not keys.get("Name"):
        return "no application with a name"
    if "OnlyShowIn" in keys and "KDE" not in names("OnlyShowIn") or "KDE" in names("NotShowIn"):
        return "not for KDE"
    if keys.get("TryExec") and not (os.path.isabs(keys["TryExec"]) and os.access(keys["TryExec"], os.X_OK)):
        return f"TryExec={keys['TryExec']}"


def entry(h):
    """The one menu entry for Council, as words. None for a command that can't be read."""
    files = [f for f in (h.home / ".local/share/applications").glob("*.desktop") if "council" in f.name.lower()]
    h.check(len(files) == 1, "one menu entry", files)
    group, lines, keys = None, [], {}
    for x in files[0].read_text().splitlines() if files else ():
        group = x.strip() if x.startswith("[") else group
        if group == "[Desktop Entry]" and "=" in x and not x.startswith("#"):
            key, value = (w.strip() for w in x.split("=", 1))
            h.check(key == "Exec" or key not in keys, "menu entry says each thing once", key)
            keys[key] = value
            lines += [value] if key == "Exec" else []
    hidden = hidden_in_kde(keys)
    h.check(not hidden, "KDE shows the menu entry", hidden)
    if not h.check(len(lines) == 1, "one command in the menu entry", lines) or hidden:
        return None
    try:
        return shlex.split(lines[0])
    except ValueError as e:
        h.check(False, "menu entry can be read", f"{e}: {lines[0]}")
        return None


def install(h, tag="edge"):
    """Run install.sh in the box. `edge` builds are the only ones it takes without the release key."""
    release = h.fix / "release"
    shutil.copyfile(h.council, release / "council-linux-x86_64")
    (release / "council.png").write_bytes(b"png")
    tools = h.script_tools("install-bin", "mkdir", "mktemp", "chmod", "mv", "cp", "cat", "sed", "grep", "cmp", "head", "tail", "wc", "base64", "openssl")
    for name in ("gh", "update-desktop-database"):
        h.stub(tools / name, name)
    env = {k: v for k, v in h.env(CONTAINER_ID="claude", PATH=str(tools)).items() if k not in ("PYTHONPATH", "XDG_STATE_HOME")}
    done = subprocess.run(["/bin/bash", str(h.package / "scripts/install.sh"), tag], env=env, cwd=h.home, stdin=subprocess.DEVNULL,
                          capture_output=True, text=True, timeout=60)
    h.check(done.returncode == 0, "install works", done.stderr[-500:])
    return done


def installed(h):
    """The command to run, or None unless the menu entry is exactly the agreed one and all three installed programs
    are the commit's own. Whatever else an entry says is reported, never run."""
    argv, good = entry(h), ["/usr/bin/python3", str(h.app.parent / "council-launcher.py"), "--box", "claude", "--app", str(h.app)]
    ok = h.check(argv == good, "menu entry follows the contract", argv)
    ok &= h.check(h.app.is_file() and not h.app.is_symlink() and os.access(h.app, os.X_OK) and not h.app.stat().st_mode & 0o022
                  and filecmp.cmp(h.app, h.council, shallow=False), "installed Council is the build under test", h.app)
    for name in ("council-launcher.py", "council-startup-dialog.py"):
        path = h.app.parent / name
        there = h.check(path.is_file() and not path.is_symlink() and not path.stat().st_mode & 0o022, "both programs are installed", path)
        ok &= there and h.check(path.read_bytes() == (h.package / "scripts" / name).read_bytes(), "installed copy is this version", path)
    return good if ok else None


def opens_from_menu(h, b, before, argv, version="0.1.69"):
    """Installing changed only its own files. Then the entry opens Council, played by the stand-in, which takes the
    real one's place only after that was checked."""
    now = h.snapshot()
    h.check(not {k for k, v in before.items() if now.get(k) != v}, "user data unchanged by installing")
    if not argv:
        return h
    h.install_app(version)
    h.before = h.snapshot()
    h.quiet = True
    h.launch(argv=argv)
    h.check(h.opened(b.open + 2) is not None, "Council opens")
    h.check([e["version"] for e in h.events("start")] == [version], "the installed version opens", h.events("start"))
    return h.finish()


@packaging
def first_install_then_menu_entry(new, b):
    h = new(path_app=False, init=2, marker="missing")
    before = h.before
    install(h)
    return opens_from_menu(h, b, before, installed(h))


@packaging
def old_entry_is_replaced_once(new, b):
    """0.1.69's entry, then installing twice: one entry, the agreed one each time, and it opens the new version."""
    h = new(path_app=False, status="running")
    before = h.before
    (h.home / ".local/share/applications/council.desktop").write_text(OLD_ENTRY.format(app=h.app))
    install(h)
    first = installed(h)
    install(h)
    return opens_from_menu(h, b, before, first and installed(h), "9.9.9")


@packaging
def launcher_is_put_back_by_installing_again(new, b):
    """The launcher was damaged and its dialog lost: installing again repairs both."""
    h = new(path_app=False, status="running")
    before = h.before
    install(h)
    (h.app.parent / "council-launcher.py").write_text("broken")
    (h.app.parent / "council-startup-dialog.py").unlink(missing_ok=True)
    install(h)
    return opens_from_menu(h, b, before, installed(h))


@packaging
def own_menu_entry_is_kept(new, b):
    """An entry that the user changed stays byte for byte."""
    h = new(path_app=False, status="running")
    path = h.home / ".local/share/applications/council.desktop"
    path.write_text(OLD_ENTRY.format(app=h.app) + "X-Mine=1\n")
    before = h.snapshot()
    install(h)
    h.check(not {k for k, v in before.items() if h.snapshot().get(k) != v}, "user data unchanged by installing")
    h.before = h.snapshot()
    h.launch(["--box", "claude"])  # so that the general checks have a launcher to look at
    return h.finish()
