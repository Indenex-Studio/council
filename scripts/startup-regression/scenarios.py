"""What the launcher has to do, seen only from outside. Each function builds a Host and returns it judged.
`b` holds the time limits: open (seconds until Council is up) and fail (seconds until the user is told)."""
import filecmp
import os
import re
import shlex
import shutil
import subprocess
import time
from types import SimpleNamespace

from fakehost import FAILURE, MESSAGES, SECRETS, SOON, alive, key, signature, specific

ALL = {}

def scenario(f):
    ALL[f.__name__] = f
    return f


def cause(reasons, words, rows, *log):
    return SimpleNamespace(reasons=set(reasons.split()), words=words, rows=rows if isinstance(rows, tuple) else (rows,), log=log)


# What the user has to be told: the category for the failure window, what its message has to say, what its diagnostics
# have to say, and what has to be in the log. Each pattern fits this cause and no text that fits any failure.
TIMED_OUT = r'timed_out\W+true|no answer'
APP_MISSING = cause("app_missing", r"app missing|Council is missing|program can.t be found", r"program unavailable|app missing", r"app_missing", r"exit.code\W+1\b")
LIBRARY = cause("app_dependency_missing", r"librar|dependency", r"missing library|dependency missing", r"app_dependency_missing", r"libwebkit|app_libraries")
CHECK_FAILED = cause("app_check_failed", r"check failed|couldn.t (check|be checked)", r"check failed", r"app_check_failed", r"exit.code\W+126\b")
CRASHED = cause("launch_failed app_exited_early", r"closed|launch failed|exited early", r"launch failed|early exit|exited early",
                r"launch_failed|app_exited_early", r"exit.code\W+127\b")
NOT_READY = cause("app_not_ready", r"hasn.t answered|didn.t get ready|not ready", r"not ready", r"not.ready")
PODMAN = cause("podman_missing", r"podman (missing|wasn.t found)|find Podman", r"podman (unavailable|missing)", r"podman_missing")
DISTROBOX = cause("distrobox_missing", r"distrobox (missing|wasn.t found)|find Distrobox", r"distrobox (unavailable|missing)", r"distrobox_missing")
BOX_MISSING = cause("container_missing", r"container missing|doesn.t exist|find Council.s container", r"container missing", r"container_missing", r"exit.code\W+125\b")
BOX_EXITED = cause("container_exited", r"container (stopped|exited)|stopped again", r"container exited", r"container_exited", r'"exited"|running containers')
BOX_UNHEALTHY = cause("container_unhealthy", r"health", r"unhealthy", r"container_unhealthy", r'health\W+unhealthy|running/unhealthy')
BOX_PAUSED = cause("container_paused", r"paused", r"container paused", r"container_paused", r'state\W+paused|paused/')
STORAGE = cause("storage_mount_failure container_start_failed", r"storage mount failure|temporary file|files weren.t available|start Council.s container|box .*couldn.t be started$|container start failed",
                (r"exit code 125\b", r"temporary|start"), r"storage_mount_failure|passwd", r"exit.code\W+125\b")
SETUP = cause("container_init_timeout", r"container was ready|setting up|init timeout", r"readiness not confirmed|init timeout", r"container_init_timeout",
              r'state\W+running|setup didn.t finish')
NO_ANSWER = cause("podman_unresponsive", r"didn.t answer|unresponsive", r"podman timeout|unresponsive", r"podman_unresponsive", TIMED_OUT)
START_HANGS = cause("container_start_timeout", r"container started in time|box .*didn.t start in time|start timeout", r"start timeout", r"container_start_timeout", TIMED_OUT)
ARGUMENTS = cause("invalid_arguments", r"argument", r"invalid arguments", r"invalid_arguments")


def opens(h, b, extra=0):
    """Council opens in time, without the user having to do anything."""
    p = h.launch()
    took = h.opened(b.open + extra)
    h.check(took is not None, "Council opens", f"not within {b.open + extra} s")
    h.notes.append(f"opened after {took} s")
    return p


def no_second(h, p):
    """A click that has nothing to open: once its launcher ended, or had long enough to, there's still one start."""
    h.ended(p, SOON)
    time.sleep(1)
    h.check(len(h.events("start")) == 1 and not h.events("second"), "one start", h.read("app.jsonl"))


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
    h.failed_visibly(b.fail, CHECK_FAILED)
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
    """The launcher gets over it by itself, in the time for opening. The user sees Council, not a question."""
    h = new(fail_starts=1)
    opens(h, b, 4)
    h.check(len(h.calls("podman", "start")) == 2, "starts it once more", h.calls("podman", "start"))
    return h.finish()


def after_retry(h, b, extra=0):
    """The user pressed Retry: from then on Council has the ordinary time to open, and really starts anew."""
    h.quiet = False
    h.wait(lambda: h.dialogs() and h.dialogs()[0]["answered"], b.fail)
    at = h.dialogs()[0]["answered"] if h.dialogs() else None
    if not h.check(at, "tells the user", "no window, or no answer"):
        return h.finish()
    h.wait(lambda: h.events("start"), at + b.open + extra - time.time())
    if h.check(h.events("start"), "Council opens after Retry", f"not within {b.open + extra} s of it"):
        h.notes.append(f"opened {h.events('start')[0]['t'] - at:.1f} s after Retry")
    h.check(h.events("start") and h.events("start")[0]["t"] > at, "waits for the user's Retry", h.events("start"))
    time.sleep(2)
    h.check(len(h.events("start")) == 1, "one start", h.events("start"))
    h.check(len(h.dialogs()) == 1, "one failure window", [d["args"] for d in h.dialogs()])
    h.no_failure_messages()
    return h.finish()


@scenario
def passwd_125_until_the_user_retries(new, b):
    h = new(fail_starts=10**6, answers=[{"code": 10, "after": 2, "change": {"fail_starts": 0}}])
    p = h.launch()
    h.wait(h.dialogs, b.fail)
    h.check(h.dialogs() and h.dialogs()[0]["t"] - p.began <= b.fail, "tells the user in time")
    h.wait(lambda: h.dialogs() and h.dialogs()[0]["answered"], SOON)
    for d in h.dialogs():
        h.names(STORAGE, d)
    return after_retry(h, b, 4)


@scenario
def passwd_125_lasting(new, b):
    h = new(fail_starts=10**6)
    h.launch()
    h.failed_visibly(b.fail, STORAGE)
    starts = len(h.calls("podman", "start"))
    h.check(1 <= starts <= 10, "few start attempts", starts)
    h.notes.append(f"{starts} start attempts")
    h.check(not h.events("start"), "Council stays closed")
    return h.finish()


# Things that are missing or broken

def broken(new, b, why, prepare=None, **state):
    h = new(**state)
    if prepare:
        prepare(h)
    h.launch()
    h.failed_visibly(b.fail, why)
    h.check(not h.events("start"), "Council stays closed")
    return h.finish()


@scenario
def app_missing(new, b):
    return broken(new, b, APP_MISSING, path_app=False, status="running")


@scenario
def podman_missing(new, b):
    return broken(new, b, PODMAN, lambda h: h.remove_tools("podman"))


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
        h.failed_visibly(b.fail, DISTROBOX)
    return h.finish()


@scenario
def container_missing(new, b):
    """distrobox would offer to create a new, empty one."""
    return broken(new, b, BOX_MISSING, exists=False)


@scenario
def app_library_missing(new, b):
    return broken(new, b, LIBRARY, status="running",
                  missing_library="libwebkit2gtk-4.1.so.0")


@scenario
def container_stops_during_setup(new, b):
    return broken(new, b, BOX_EXITED, init=30, crash_after=1.5)


@scenario
def container_unhealthy(new, b):
    """Podman's health check fails, and nothing else: programs in the box still start."""
    return broken(new, b, BOX_UNHEALTHY, status="running", health="unhealthy")


@scenario
def container_cannot_start_programs(new, b):
    return broken(new, b, CHECK_FAILED, status="running", exec_broken=True)


@scenario
def container_paused(new, b):
    return broken(new, b, BOX_PAUSED, status="paused")


@scenario
def setup_never_finishes(new, b):
    """Up, but never idle: opening Council in a half-made container is not a rescue."""
    return broken(new, b, SETUP, init=10**6, marker="missing")


# Programs that hang

@scenario
def inspect_hangs(new, b):
    return broken(new, b, NO_ANSWER, hang={"inspect": 1, "exists": 1, "ps": 1})


@scenario
def start_hangs(new, b):
    return broken(new, b, START_HANGS, hang={"start": 10**6})


@scenario
def start_hangs_and_ignores_sigterm(new, b):
    return broken(new, b, START_HANGS, hang={"start": 10**6}, stubborn=True)


@scenario
def exec_hangs(new, b):
    return broken(new, b, NO_ANSWER, status="running", hang={"exec": 1})


@scenario
def logs_hang(new, b):
    h = new(init=2, hang={"logs": 1})
    opens(h, b, 2)
    return h.finish()


# More than one launch

def together(h, b, count, extra=0):
    """One Council, and nobody is told that something failed, because nothing did."""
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
    h.wait(lambda: h.events("ready"), SOON)
    time.sleep(1)  # open for the first launcher too, which is no longer "opening"
    second = h.launch()
    no_second(h, second)
    h.notes.append("second launch " + ("ended" if second.poll() is not None else "waits with the first"))
    return h.finish()


@scenario
def parallel_failure_and_retry(new, b):
    """Three clicks, one failure: one window, not three. Its Retry opens one Council. The user takes longer to answer
    than another try would take to fail."""
    h = new(fail_starts=10**6, answers=[{"code": 10, "after": 10, "change": {"fail_starts": 0}}] + [{"code": 0}] * 2)
    for _ in range(3):
        h.launch()
    return after_retry(h, b, 4)


@scenario
def parallel_failure_and_close(new, b):
    """The same three clicks, and the user closes the window. That was the answer to all three: nobody asks again, also
    not one that only waited until the window was gone."""
    h = new(fail_starts=10**6, answers=[{"code": 0, "after": 2}] + [{"code": 0}] * 5)
    for _ in range(3):
        h.launch()
    for p in h.procs:
        h.check(h.ended(p, 3 * b.fail) is not None, "ends in time")
    if h.check(h.dialogs(), "tells the user", "no window"):
        h.names(STORAGE, h.dialogs()[0])
        late = [round(d["t"] - h.dialogs()[0]["answered"], 1) for d in h.dialogs()[1:]]
        h.check(not late, "one failure window", f"{len(late)} more, this many seconds after the first was closed: {late}")
    h.no_failure_messages()
    h.check(not h.events("start"), "Council stays closed")
    return h.finish()


# What the user answers

@scenario
def retry_after_the_app_is_back(new, b):
    h = new(status="running", answers=[{"code": 10, "after": 1, "restore_app": True}])
    os.rename(h.app, h.fix / "app.away")
    h.launch()
    return after_retry(h, b)


@scenario
def retry_twice_then_dismiss(new, b):
    """Each Retry looks again before it says the same thing again. Closing the window ends it."""
    h = new(status="running", path_app=False, answers=[{"code": 10}, {"code": 10}, {"code": 0}])
    h.launch()
    h.failed_visibly(b.fail, APP_MISSING, dialogs=3)
    d = h.dialogs()
    for one, two in zip(d, d[1:]):
        tried = [c for c in h.calls("podman") if one["answered"] and one["answered"] <= c["t"] <= two["t"]]
        h.check(tried, "Retry tries again", "nothing was asked between two windows")
    return h.finish()


@scenario
def retry_after_a_timeout_has_its_own_time(new, b):
    """The first try used up its limit. The user then puts it right, and setup needs five more seconds."""
    h = new(init=10**6, marker="missing", answers=[{"code": 10, "after": 2, "finish_in": 5}])
    h.launch()
    return after_retry(h, b, 5)


def fallback(h, b, tools=True, cause=APP_MISSING):
    h.quiet = False
    p = h.launch()
    code = h.ended(p, b.fail)
    h.check(code is not None, "ends in time")
    told = h.messages()
    if tools:
        h.check(told, "tells the user without the dialog", p.out.read_text()[-300:])
        h.check(any(FAILURE.search(t) and re.search(cause.words, specific(t), re.I) for t in h.said()), "the message names this cause", h.said())
        h.notes.append(f"fallback {told[0]}" if told else "no fallback")
        h.fallback_log(cause, "\n".join(h.said()))
    h.check(code, "says it failed", f"exit code {code}")
    h.check(p.out.read_text().strip(), "says it on stderr too")
    h.fallback_log(cause, p.out.read_text())
    return h.finish()


@scenario
def dialog_missing(new, b):
    """Council ends at once and prints secrets, which must not get into the log that the message points to."""
    s = SECRETS
    h = new(status="running", app_fault=f"council: failed with --token {s['token']} https://user:{s['key']}@example.invalid/ Bearer {s['bearer']}")
    h.dialog.unlink()
    return fallback(h, b, cause=CRASHED)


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
    # One that ended by itself since it was listed, because its parent did, is as good. While it is ending it has no
    # environment any more, so it can't be told whose it was, and still counts as alive for a moment.
    h.check(h.kill(pid) or h.wait(lambda: not alive(pid), SOON), "scenario ends only its own process", pid)


@scenario
def after_launcher_and_council_were_killed(new, b):
    h = new(status="running")
    p = opens(h, b)
    end(h, p.pid)
    for pid in h.live():
        end(h, pid)
    h.all_ended()
    h.launch()
    h.check(h.opened(b.open + 10, count=2) is not None, "Council opens again")
    return h.finish()


@scenario
def after_only_the_launcher_was_killed(new, b):
    h = new(status="running")
    p = opens(h, b)
    end(h, p.pid)
    h.check(h.ended(p, SOON) is not None and h.wait(h.answers, SOON), "only Council is left, and answers", h.read("app.jsonl"))
    no_second(h, h.launch())
    return h.finish()


@scenario
def after_a_launcher_killed_during_setup(new, b):
    h = new(init=15, marker="missing")  # long enough that the launcher is surely killed before its end
    p = h.launch()
    h.wait(lambda: h.calls("podman", "start"), b.open)
    time.sleep(1)
    end(h, p.pid)
    h.all_ended()
    h.launch()
    h.check(h.opened(b.open + 15) is not None, "Council opens")
    return h.finish()


@scenario
def after_a_crash_left_its_runtime_files(new, b):
    """Launcher, Council and the box all died at once, and then once more. Council's socket is still there each time, and
    nobody answers on it."""
    h = new(status="running")
    p = opens(h, b)
    for count in (2, 3):
        h.check(h.wait(lambda: len(h.events("ready")) == count - 1 and h.answers(), SOON), "Council answers", h.read("app.jsonl"))
        end(h, p.pid)
        for pid in h.live():
            end(h, pid)
        for pid, _ in h.leftovers(keep_box=False):
            end(h, pid)
        h.all_ended(keep_box=False)
        h.change(status="exited", pid=0, init=2)
        h.check((h.fix / "run/council/mcp.sock").is_socket(), "the scenario leaves a dead socket")
        p = h.launch()
        h.wait(lambda: len(h.events("start")) >= count, b.open + 2)
        h.check(len(h.events("start")) == count, "Council opens again", h.read("app.jsonl"))
    h.check(h.wait(lambda: len(h.events("ready")) == 3, SOON), "Council answers", h.read("app.jsonl"))
    return h.finish()


@scenario
def many_workers_and_helpers(new, b):
    """Twelve workers at work: each has its own CLI, worktree, session and `council mcp`. Their command lines name
    Council, and one runs a Council that it built itself. None of them is the installed Council, and all go on."""
    h = new(status="running")
    data, workers = h.home / ".local/share/council/projects", []
    for cli in ("claude", "codex"):
        shutil.copy2(h.app, h.fix / "container-bin" / cli)
    for i in range(12):
        tree = data / f"p{i % 3}/worktrees/council-t{i}"
        cli = ("claude", "codex")[i % 2]
        for path, text in ((tree / "work.txt", f"uncommitted work {i}"), (tree / ".git", f"gitdir: p{i % 3}/.git/worktrees/council-t{i}"),
                           (h.home / f".{cli}/sessions/t{i}.jsonl", f'{{"session": {i}}}\n')):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        config = f'{{"mcpServers":{{"council":{{"command":"{h.app}","args":["mcp"]}}}}}}'
        workers.append((h.helper("--resume", f"t{i}", "--mcp-config", config, program=h.fix / "container-bin" / cli, cwd=tree), tree))
        workers.append((h.helper("mcp", cwd=tree), tree))
    h.helper("node")
    built = tree / "src-tauri/target/debug/council"
    built.parent.mkdir(parents=True)
    shutil.copy2(h.app, built)
    workers.append((h.helper(program=built, cwd=tree), tree))

    def beats():
        counts = {e["pid"]: h.fix / f"beat-{e['pid']}" for e in h.events("worker")}
        return {pid: int(f.read_text().split()[0]) for pid, f in counts.items() if f.exists() and f.read_text()}
    h.wait(lambda: len(h.events("mcp", "node", "worker")) == 26 and len(beats()) == 13, SOON)
    h.check(len(h.events("mcp", "node", "worker")) == 26, "the scenario's workers are there", h.read("app.jsonl"))
    h.before = h.snapshot()
    opens(h, b)
    during = beats()
    h.finish()
    after = h.wait(lambda: (now := beats()) and len(now) == len(during) == 13 and all(now[pid] > n for pid, n in during.items()) and now, SOON)
    h.check(after, "every worker works on", (during, beats()))
    where = {p.pid: os.readlink(f"/proc/{p.pid}/cwd") for p, _ in workers if p.poll() is None}
    h.check(where == {p.pid: str(tree) for p, tree in workers}, "every worker is still in its own worktree", where)
    h.notes.append(f"{len(h.expected)} worker processes, {len(set(where.values()))} worktrees")
    (h.fix / "quit-helpers").touch()
    return h


@scenario
def council_runs_but_never_gets_ready(new, b):
    """A running Council is the user's data at work: warn on the screen, not only in a log, and leave it alone."""
    h = new(status="running")
    h.quiet = False
    (h.fix / "no-socket").touch()
    p = h.launch()
    h.check(h.opened(b.open) is not None, "Council opens")
    h.wait(lambda: p.poll() is not None or h.messages() or h.dialogs(), b.fail)
    # The window is recorded when it's called. What it shows, and its diagnostics, come after that.
    h.check(h.wait(lambda: all(d["answered"] for d in h.dialogs()), SOON), "the window is answered", h.dialogs())
    h.check(len(h.live()) == 1, "Council keeps running", h.read("app.jsonl"))
    shown = h.messages() + ["the dialog"] * len(h.dialogs())
    h.check(shown, "warns the user visibly", "nothing on the screen")
    h.check(all(re.search(NOT_READY.words, specific(t), re.I) for t in h.said()), "the message names this cause", h.said())
    for d in h.dialogs():
        h.names(NOT_READY, d)
    h.notes.append(f"warns with {shown[0]}" if shown else "says nothing")
    return h.finish()


# Updates

def update(h, b):
    """updater.rs replaces the file, ends the old copy, and the old copy starts the new one in the container."""
    h.wait(lambda: h.events("ready"), SOON)
    time.sleep(1)  # the updater first looks some time after the start
    (h.fix / "update.bin").write_bytes(h.binary("9.9.9"))
    os.chmod(h.fix / "update.bin", 0o755)
    (h.fix / "update").touch()
    h.check(h.opened(b.open, count=2) is not None, "new version opens")
    time.sleep(3)
    h.check([e["version"] for e in h.events("start")] == ["0.1.69", "9.9.9"], "new version keeps running", h.read("app.jsonl"))


def closed(h):
    """The user closes Council, and all of it ends."""
    (h.fix / "quit").touch()
    h.wait(lambda: not h.live(), SOON)
    h.all_ended()
    (h.fix / "quit").unlink()


@scenario
def update_restarts_council(new, b):
    """0.1.69 updates itself, and the new version writes the launcher pair and a new menu entry, played here. That entry
    finds the Council that is open, and after closing it opens the new version."""
    h = new(status="running")
    (h.home / ".local/share/applications/council.desktop").write_text(OLD_ENTRY.format(app=h.app))
    p = opens(h, b)
    update(h, b)
    for name in ("council-launcher.py", "council-startup-dialog.py"):
        shutil.copy2(h.fix / "install" / name, h.app.parent / name)
    (h.home / ".local/share/applications/council.desktop").write_text(NEW_ENTRY.format(app=h.app))
    argv = entry(h)
    if not h.check(argv == agreed(h), "menu entry follows the contract", argv):
        return h.finish()
    h.before = h.snapshot()
    h.ended(h.launch(argv=argv), SOON)
    time.sleep(1)
    h.check(len(h.events("start")) == 2 and not h.events("second"), "one start after the update", h.read("app.jsonl"))
    h.notes.append("first launcher " + ("ended" if p.poll() is not None else "still waits"))
    closed(h)
    h.launch(argv=argv)
    h.wait(lambda: len(h.events("start")) > 2, b.open)
    h.check([e["version"] for e in h.events("start")][2:] == ["9.9.9"], "the regenerated entry opens the new version", h.events("start"))
    return h.finish()


# The log

@scenario
def log_leaves_secrets_out(new, b):
    s = SECRETS
    h = new(fail_starts=10**6, secret_error=f"\nGH_TOKEN={s['token']} ANTHROPIC_API_KEY={s['key']}\nAuthorization: Bearer {s['bearer']}\n\x1b[31mred\x1b[0m",
            secret_line=f"token={s['token']}")
    h.launch()
    h.failed_visibly(b.fail, STORAGE)
    return h.finish()


@scenario
def log_leaves_secrets_of_council_out(new, b):
    s = SECRETS
    h = new(status="running", app_fault=f"council: failed with --token {s['token']} https://user:{s['key']}@example.invalid/ Bearer {s['bearer']}")
    h.launch()
    h.failed_visibly(b.fail, CRASHED)
    return h.finish()


@scenario
def logs_rotate(new, b):
    h = new(status="running", app_fault="council: " + "x" * 200_000)
    h.quiet = False
    sizes, first, last = [], None, None

    def kept():
        return {f: f.read_bytes() for f in h.logs.rglob("*") if f.is_file() and not f.is_symlink() and f.stat().st_size} if h.logs.exists() else {}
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
    h.quiet = False
    good = ["--box", "claude", "--app", str(h.app)]
    for args in (["--box", "claude", "--app", "council"], ["--app", str(h.app)], ["--box", "claude"], [*good, "--", "touch", "x"],
                 [*good, "extra"], ["--box", "--root", "--app", str(h.app)], ["--box", "a;touch x", "--app", str(h.app)]):
        code = h.ended(h.launch(args), b.fail)
        h.check(code, "refuses bad arguments", f"{args[:4]} ended with {code}")
    h.check(not h.events("start"), "Council stays closed")
    for d in h.dialogs():
        h.names(ARGUMENTS, d)
    return h.finish()


@scenario
def odd_characters_are_never_a_command(new, b):
    """Opens it or refuses it, but never runs part of a path."""
    h = new(status="running", app_dir="{home}/a b;touch pwned;$(touch pwned)")
    p = h.launch()
    h.wait(lambda: h.events("start") or p.poll() is not None, b.fail)
    h.check(h.events("start") or h.dialogs(), "opens or tells the user")
    h.notes.append("opens" if h.events("start") else "refuses")
    for d in h.dialogs():
        h.names(ARGUMENTS, d)
    h.check(not list(h.fix.rglob("pwned")), "path is never a command")
    return h.finish()


# Packaging: scripts/install.sh and the real Council program of the same commit, which writes the menu entry

PACKAGING = {}
OLD_PROGRAM = ".local/share/council/app/council"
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
NEW_ENTRY = OLD_ENTRY.replace("distrobox enter claude -- {app}", "/usr/bin/python3 {app}-launcher.py --box claude --app {app}")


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


def agreed(h):
    """The command that the contract wants in the menu entry."""
    return ["/usr/bin/python3", str(h.app.parent / "council-launcher.py"), "--box", "claude", "--app", str(h.app)]


def no_other_files(h):
    known = {"council", "council-launcher.py", "council-startup-dialog.py"}
    extra = {f.name for f in h.app.parent.iterdir()} - known if h.app.parent.exists() else set()
    extra |= {f.name for f in (h.home / ".local/share/applications").iterdir()} - {"council.desktop", "other.desktop", "mimeinfo.cache"}
    h.check(not extra, "installing leaves no other files", sorted(extra))


def regenerate(h):
    """The commit's own Council writes its launcher pair and menu entry: `council shortcut`, which opens no window."""
    if not h.check(b"council-shortcut-v1" in h.council.read_bytes(), "Council can write its menu entry", "it has no `shortcut` command"):
        return
    env = {k: v for k, v in h.env(CONTAINER_ID="claude", PATH=str(h.fix / "bin")).items() if k not in ("PYTHONPATH", "XDG_STATE_HOME", "DISPLAY")}
    done = subprocess.run([str(h.app), "shortcut", "--box", "claude"], env=env, cwd=h.home, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
    h.check(done.returncode == 0, "Council writes its menu entry", done.stderr[-500:])
    no_other_files(h)


def install(h, spoil=None):
    """Run install.sh in the box on a release signed with a key of this run. The script is a copy that trusts that
    key and is otherwise the commit's own. `spoil` changes the release after signing. Returns the exit code."""
    release, build = h.fix / "release", h.council.read_bytes()
    (release / "council-linux-x86_64").write_bytes(build)
    (release / "council-linux-x86_64.sig").write_bytes(signature(build, h.fix))
    (release / "council.png").write_bytes(b"png")
    if spoil:
        spoil(release)
    text, keys = re.subn(r'(?<=local key=")[^"]*(?=")', lambda _: key()[1], (h.package / "scripts/install.sh").read_text())
    h.check(keys == 1, "install.sh checks a signature", f"{keys} keys")
    script = h.fix / "install.sh"
    script.write_text(text)
    tools = h.script_tools("install-bin", "mkdir", "mktemp", "chmod", "mv", "cp", "ln", "find", "cat", "sed", "grep", "cmp", "head", "tail", "wc",
                           "base64", "openssl")
    for name in ("gh", "update-desktop-database"):
        h.stub(tools / name, name)
    env = {k: v for k, v in h.env(CONTAINER_ID="claude", PATH=str(tools)).items() if k not in ("PYTHONPATH", "XDG_STATE_HOME")}
    done = subprocess.run(["/bin/bash", str(script)], env=env, cwd=h.home, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
    no_other_files(h)
    if not spoil:
        h.check(done.returncode == 0, "install works", done.stderr[-500:])
    return done.returncode


def installed(h):
    """The command to run, or None unless the menu entry is exactly the agreed one and all three installed programs
    are the commit's own. Whatever else an entry says is reported, never run."""
    argv, good = entry(h), agreed(h)
    ok = h.check(argv == good, "menu entry follows the contract", argv)
    ok &= h.check(h.app.is_file() and not h.app.is_symlink() and os.access(h.app, os.X_OK) and not h.app.stat().st_mode & 0o022
                  and filecmp.cmp(h.app, h.council, shallow=False), "installed Council is the build under test", h.app)
    for name in ("council-launcher.py", "council-startup-dialog.py"):
        path = h.app.parent / name
        there = h.check(path.is_file() and not path.is_symlink() and not path.stat().st_mode & 0o022, "both programs are installed", path)
        ok &= there and h.check(path.read_bytes() == (h.package / "scripts" / name).read_bytes(), "installed copy is this version", path)
    return good if ok else None


def opens_from_menu(h, b, before, argv, version="0.1.69", earlier=0):
    """Installing changed only its own files. Then the entry opens Council, played by the stand-in, which takes the
    real one's place only after that was checked."""
    now = h.snapshot()
    h.check(not {k for k, v in before.items() if now.get(k) != v}, "user data unchanged by installing")
    if not argv:
        return h
    h.install_app(version)
    h.before = h.snapshot()
    h.launch(argv=argv)
    h.wait(lambda: len(h.events("start")) > earlier, b.open + 2)
    h.check(len(h.events("start")) > earlier, "Council opens")
    h.check([e["version"] for e in h.events("start")][earlier:] == [version], "the installed version opens", h.events("start"))
    return h.finish()


@packaging
def first_install_then_menu_entry(new, b):
    h = new(path_app=False, init=2, marker="missing")
    before = h.before
    install(h)
    return opens_from_menu(h, b, before, installed(h))


@packaging
def old_entry_is_replaced_once(new, b):
    """0.1.69 and its entry, then installing twice: one entry, the agreed one each time, and it opens the new version."""
    h = new(status="running")
    before = {k: v for k, v in h.before.items() if k != OLD_PROGRAM}
    (h.home / ".local/share/applications/council.desktop").write_text(OLD_ENTRY.format(app=h.app))
    install(h)
    first = installed(h)
    install(h)
    return opens_from_menu(h, b, before, first and installed(h), "9.9.9")


@packaging
def old_program_is_replaced_while_it_is_open(new, b):
    """0.1.69 was opened by its own menu entry and is still open during the install. It goes on in its old file, the
    new program takes the name in one step, and after closing the old one the new entry opens the new one."""
    h = new(status="running")
    before = {k: v for k, v in h.before.items() if k != OLD_PROGRAM}
    (h.home / ".local/share/applications/council.desktop").write_text(OLD_ENTRY.format(app=h.app))
    old, was = h.app.read_bytes(), h.app.stat().st_ino
    h.launch(argv=[str(h.fix / "bin/distrobox"), "enter", "claude", "--", str(h.app)])
    h.check(h.opened(b.open) is not None, "0.1.69 opens")
    h.wait(lambda: h.events("ready"), SOON)
    running = h.live()
    install(h)
    argv = installed(h)
    h.check(h.app.exists() and h.app.stat().st_ino != was and h.app.read_bytes() != old, "the old program is replaced")
    h.check(running and h.live() == running, "never ends a running Council", (running, h.live()))
    for pid in h.live():
        now = os.stat(f"/proc/{pid}/exe")
        h.check((now.st_ino, now.st_nlink) == (was, 0), "the old Council keeps its own file", (now.st_ino, was, now.st_nlink))
    closed(h)
    return opens_from_menu(h, b, before, argv, "9.9.9", earlier=1)


@packaging
def entry_is_regenerated_after_an_update(new, b):
    """0.1.69, opened by its own entry, updates itself. Then the new version's own program writes the entry anew: once in
    place of the old one, and once after it was lost. The result opens the new version."""
    h = new(status="running")
    path = h.home / ".local/share/applications/council.desktop"
    before = {k: v for k, v in h.before.items() if k != OLD_PROGRAM}
    path.write_text(OLD_ENTRY.format(app=h.app))
    h.launch(argv=[str(h.fix / "bin/distrobox"), "enter", "claude", "--", str(h.app)])
    h.check(h.opened(b.open) is not None, "0.1.69 opens")
    update(h, b)
    closed(h)
    h.app.write_bytes(h.council.read_bytes())  # the real one, for as long as it writes its entry
    os.chmod(h.app, 0o755)
    regenerate(h)
    first = installed(h)
    path.unlink()
    regenerate(h)
    return opens_from_menu(h, b, before, installed(h) and first, "9.9.9", earlier=2)


@packaging
def a_refused_download_changes_nothing(new, b):
    """Unsigned, or signed for another file: 0.1.69 and its entry stay as they are, and still open."""
    h = new(status="running")
    (h.home / ".local/share/applications/council.desktop").write_text(OLD_ENTRY.format(app=h.app))
    h.before = h.snapshot()
    for spoil in (lambda r: (r / "council-linux-x86_64.sig").unlink(), lambda r: (r / "council-linux-x86_64").write_bytes(b"another program")):
        h.check(install(h, spoil) != 0, "refuses a bad download")
        now = h.snapshot()
        h.check(now == h.before, "a refused download changes nothing", sorted(k for k in {**now, **h.before} if now.get(k) != h.before.get(k)))
    h.launch()
    h.check(h.opened(b.open) is not None, "Council opens")
    h.check([e["version"] for e in h.events("start")] == ["0.1.69"], "the old version opens", h.events("start"))
    return h.finish()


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
    h.quiet = False
    h.launch(["--box", "claude"])  # so that the general checks have a launcher to look at
    return h.finish()
