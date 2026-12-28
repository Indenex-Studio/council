#!/usr/bin/env python3
"""Prove that the checked-out commit works. This replaces the test jobs on GitHub.

    python3 scripts/proof.py --setup     # once per container: system libraries, Rust, downloads
    python3 scripts/proof.py --check     # seconds: can this container run the proof at all?
    python3 scripts/proof.py             # run every check, write the report
    python3 scripts/proof.py --retry     # an author after a fix: run what failed and what the fix can reach
    python3 scripts/proof.py --result    # after a lost connection: wait for the run, show its report
    python3 scripts/proof.py --landed    # after the merge: is main exactly what was proven?

Exit code 0: proven. 1: a check failed. 2: nothing is known about the commit, because this container
can't run the proof or the run was cut off. Runs in a cloud worker's container, never on the user's
computers. See docs/proof.md.
"""
import argparse
import fcntl
import functools
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "src-tauri/target/proof"
APP = OUT / "council"
# Beside OUT, which every run clears.
LOCK = ROOT / "src-tauri/target/proof.lock"
RUN_LOG = ROOT / "src-tauri/target/proof-run.log"
EARLIER = ROOT / "src-tauri/target/proof-runs.jsonl"
# What --retry relies on: each run's own checks here, and the files they left. Outside the checkout, so a copy
# of the checkout never carries passes along. See `identity` for what else ties it to this worker.
STORE = Path.home() / ".cache/council-proof" / hashlib.sha256(str(ROOT).encode()).hexdigest()[:12]
KEPT_RUNS = 12
PACKAGES = """build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev
 libjavascriptcoregtk-4.1-dev librsvg2-dev libayatana-appindicator3-dev libssl-dev libxdo-dev cmake clang
 libclang-dev libvulkan-dev glslc gstreamer1.0-plugins-base gstreamer1.0-plugins-good xvfb dbus-x11
 imagemagick""".split()
# What the builds link against, by pkg-config name. Present tools alone don't mean these are.
LIBRARIES = """webkit2gtk-4.1 javascriptcoregtk-4.1 libsoup-3.0 gtk+-3.0 librsvg-2.0 ayatana-appindicator3-0.1
 openssl vulkan""".split()
TOOLS = "git cc cmake clang glslc pkg-config node npm npx xvfb-run dbus-run-session import identify".split()
NODE = 22  # vitest's minimum
DISK_GB = 15  # a build from scratch
# Where nobody can be root (Codex cloud), the system packages go into a Docker image and the checks run in it.
# Without Error-Mode, apt takes a server it can't reach for a warning, and then says that every package is unknown.
# The limits on compiling are those of the first proof that passed in Codex.
IMAGE = f"""FROM node:22-bookworm-slim AS node
FROM ubuntu:24.04
RUN apt-get update -o APT::Update::Error-Mode=any -o Acquire::http::Timeout=20 \\
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \\
    git python3 ca-certificates curl file procps xauth fonts-dejavu-core libgl1-mesa-dri {" ".join(PACKAGES)} \\
    && rm -rf /var/lib/apt/lists/*
COPY --from=node /usr/local/bin/node /usr/local/bin/node
COPY --from=node /usr/local/lib/node_modules /usr/local/lib/node_modules
RUN ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \\
    && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx
ENV COUNCIL_PROOF_IMAGE=1 COUNCIL_PROOF_CLOUD=1 CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0
"""
TAG = "council-proof:" + hashlib.sha256(IMAGE.encode()).hexdigest()[:12]
INSIDE = os.environ.get("COUNCIL_PROOF_IMAGE") == "1"
# The image's home folder: Rust, crates and npm's cache. In Codex the real home folder is read-only, but the one
# that holds the checkout isn't. It must not be in the checkout, except where git ignores it.
STATE = ROOT.parent / ".council-proof" if os.access(ROOT.parent, os.W_OK) else ROOT / "src-tauri/target/council-proof"
RUSTUP = "https://static.rust-lang.org/rustup/dist/{}-unknown-linux-gnu/rustup-init"
TIMEOUT = 45 * 60
HEARTBEAT = 60

# How each test runner reports (tests passed, tests skipped). A step fails unless some test really ran,
# so a filter or a broken runner that runs nothing can't count as a pass.
# Tests a filter left out make the whole line not count.
CARGO = r"^test result: ok\. (?P<passed>\d+) passed; 0 failed; (?P<skipped>\d+) ignored; \d+ measured; 0 filtered out"
VITEST = r"^\s*Tests\s+(?P<passed>\d+) passed(?: \| (?P<skipped>\d+) skipped)?"
UNITTEST = r"^Ran (?P<ran>\d+) tests? in .*\n\nOK(?: \((?:.*?skipped=(?P<skipped>\d+))?.*\))?$"


class Failed(Exception):
    pass


def cannot(why):
    """Stop without a verdict on the commit. Never exit code 1, which means a check failed."""
    print(f"{why}\nThis says nothing about the commit: it is neither proven nor failed.", file=sys.stderr, flush=True)
    sys.exit(2)


def git(*args):
    # A name in the repository can be in any encoding.
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, text=True, errors="backslashreplace").stdout.strip()


def tests_run(text, pattern):
    """(passed, skipped) over everything the output reports, ignoring terminal colours."""
    passed = skipped = 0
    for m in re.finditer(pattern, re.sub(r"\x1b\[[0-9;]*m", "", text), re.M):
        found = m.groupdict()
        skips = int(found["skipped"] or 0)
        # unittest counts skipped tests as run.
        passed += int(found["passed"]) if "passed" in found else int(found["ran"]) - skips
        skipped += skips
    return passed, skipped


def run(name, command, cwd=ROOT, env=None, timeout=TIMEOUT):
    """Run one command, its output going to the step's log. Returns the output, or raises Failed."""
    with open(OUT / f"{name}.log", "a+") as log:
        log.write(f"$ {' '.join(map(str, command))}\n")
        log.flush()
        start = log.tell()
        # Its own process group, so a timeout also ends what the command started.
        child = subprocess.Popen(command, cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=log,
                                 stderr=subprocess.STDOUT, start_new_session=True)
        try:
            code = child.wait(timeout)
        except subprocess.TimeoutExpired:
            os.killpg(child.pid, signal.SIGKILL)
            child.wait()
            raise Failed(f"timed out after {timeout} s")
        log.seek(start)
        output = log.read()
    if code:
        raise Failed(f"exit code {code}")
    return output


def counted(name, pattern, *commands, env=None):
    passed = skipped = 0
    for command, cwd in commands:
        ran, left_out = tests_run(run(name, command, cwd, env), pattern)
        if not ran:
            raise Failed(f"`{' '.join(command)}` ran no tests")
        passed, skipped = passed + ran, skipped + left_out
    return f"{passed} tests passed, {skipped} skipped"


def frontend(name):
    # With CI set, vitest refuses a leftover `.only`, which would quietly skip the rest of its file.
    return counted(name, VITEST, (["npx", "vitest", "run"], ROOT), env={**os.environ, "CI": "1"})


def types(name):
    run(name, ["npx", "svelte-check", "--tsconfig", "./tsconfig.json"])
    return "no type errors"


def tools(name):
    command = [sys.executable, "-B", "-m", "unittest"]
    return counted(name, UNITTEST, *((command, ROOT / "scripts" / d) for d in
                                     ("proof_tests", "orchestration-bench", "verification/environment")))


def build(name):
    run(name, ["npx", "tauri", "build", "--debug", "--no-bundle"])
    # The integration tests rebuild target/debug/council without its front end, so keep this one.
    shutil.copy2(ROOT / "src-tauri/target/debug/council", APP)
    return "app and front end built"


def rust(name):
    # The integration tests start the real `council mcp` helper with stand-in Claude and Codex programs.
    return counted(name, CARGO,
                   (["cargo", "test", "--locked", "--lib"], ROOT / "src-tauri"),
                   (["cargo", "test", "--locked", "--test", "integration"], ROOT / "src-tauri"),
                   (["cargo", "test", "--locked", "--test", "devices"], ROOT / "src-tauri"))


def offline(name):
    run(name, [sys.executable, "-B", "scripts/orchestration-offline.py"])
    return counted(name, CARGO, (["cargo", "test", "--manifest-path", "target/core/Cargo.toml", "--lib"], ROOT / "src-tauri"))


def desktop(home, **extra):
    """Environment for the real app with its own empty home, so it can't see anyone's data or sign-ins."""
    runtime = home / "run"
    runtime.mkdir(parents=True, exist_ok=True, mode=0o700)
    keep = {k: v for k, v in os.environ.items() if k in ("PATH", "LANG", "LC_ALL")}
    return {**keep, "HOME": str(home), "XDG_DATA_HOME": str(home / "data"), "XDG_CONFIG_HOME": str(home / "config"),
            "XDG_RUNTIME_DIR": str(runtime), "LIBGL_ALWAYS_SOFTWARE": "1", "WEBKIT_DISABLE_COMPOSITING_MODE": "1", **extra}


def window(command):
    return ["dbus-run-session", "--", "xvfb-run", "-a", "-s", "-screen 0 1400x900x24", *command]


def sandbox(name):
    # The control run loosens the sandbox on purpose: the probe must notice, or its pass means nothing.
    for mode, verdict in (("sandbox-control", "SANDBOX CONTROL OK"), ("sandbox", "SANDBOX SELFTEST PASS")):
        with tempfile.TemporaryDirectory(prefix="council-proof-", ignore_cleanup_errors=True) as home:
            output = run(name, window([str(APP)]), env=desktop(Path(home), COUNCIL_SELFTEST=mode), timeout=120)
        if verdict not in output:
            raise Failed(f"the {mode} run did not report {verdict}")
    return "real window blocked every escape attempt and drew a diagram"


def restart(name):
    """Open the app twice on the same data: it draws its window, and Everything is still on after."""
    with tempfile.TemporaryDirectory(prefix="council-proof-", ignore_cleanup_errors=True) as folder:
        home = Path(folder)
        settings = home / "config/council/settings.toml"
        settings.parent.mkdir(parents=True)
        settings.write_text('auto_approve = "all"\n')
        for n in (1, 2):
            shot = OUT / f"window-{n}.png"
            # Still running after 20 seconds is the pass; then a picture of the screen, then stop it.
            script = f'"{APP}" & app=$!; sleep 20; kill -0 $app || exit 3; import -window root "{shot}"; kill $app; wait $app; exit 0'
            run(name, window(["bash", "-c", script]), env=desktop(home), timeout=120)
            colours = int(subprocess.run(["identify", "-format", "%k", str(shot)], check=True, capture_output=True, text=True).stdout)
            if colours < 500:  # a drawn window has about 1,700; an error page is black, white and greys
                raise Failed(f"start {n} left the window blank ({colours} colours in window-{n}.png)")
            if not (home / "data/council/council.db").exists():
                raise Failed(f"start {n} created no database")
            if not re.search(r'^auto_approve = "all"$', settings.read_text(), re.M):
                raise Failed(f"Everything was changed by start {n}")
    return "window drawn on both starts, Everything kept"


# Steps in a column run one after another; the columns run side by side. Only one column compiles.
STEPS = {
    "frontend": (frontend, "Front-end tests"),
    "types": (types, "Front-end types"),
    "tools": (tools, "Script tests"),
    "build": (build, "Whole app build"),
    "rust": (rust, "Rust, coordinator and worker, and device tests"),
    "offline": (offline, "Orchestration without the desktop"),
    "sandbox": (sandbox, "Artifact sandbox in the real app"),
    "restart": (restart, "Real app opens, closes and reopens"),
}
COLUMNS = [["frontend", "types", "tools"], ["build", "rust", "offline"]]
AFTER = ["sandbox", "restart"]  # need the built app, and a quiet machine to draw in time
# What a check uses that only another check of the same run makes: the built app, and the built
# front end that the Rust library compiles in. Such a check never runs on what an earlier run left behind: when
# the maker fails, it fails without running, and when the maker runs again, so does it.
NEEDS = {"rust": ["build"], "sandbox": ["build"], "restart": ["build"]}
# For --retry. Which checks a changed path can stay out of reach of. Every path reaches every check, except
# plain source files that match a line of SOURCES in full and nothing in GLOBAL, which is looked at first.
# GLOBAL: what decides how anything is built or run, wherever it lies: manifests, lock files, build scripts,
# settings for tools, hidden files and folders, and folders of installed or built things.
# SOURCES: svelte-check reads src/ and the root's settings, never Rust files. The front-end tests do read some, to
# compare both sides, so they run after a Rust fix. The headless build has no Tauri and so no front end.
# Everything else reads across the checkout: the Rust tests take in docs/samples,
# scripts and node_modules, and the app holds the front end. scripts/proof_tests/test_retry.py holds these to the files.
GLOBAL = (r"(?i)(^|/)(\.[^/]*|node_modules|target|dist|gen|build\.rs|cargo\.[^/]*|package[^/]*\.json|rust-toolchain[^/]*|"
          r"[^/]*\.(lock|toml)|[^/]*(config|setup|workspace)[^/]*)(/|$)")
SOURCES = [(r"src-tauri/(src|tests)/([\w-]+/)*[\w-]+\.rs", {"types"}),
           (r"src/([\w-]+/)*[\w-]+(\.[\w-]+)*\.(ts|svelte|css)", {"offline"})]
# What a retry looks at in the checkout beside the commit's own files. RENEWED: installed anew by every run, or cargo's.
# MADE: what a check makes in place. CARGOS: where a check lets cargo build. Both have to stay as the last check that
# writes there left them (WRITES). LINKS: the only ones there may be. Anything else must not change.
RENEWED = (".git", "node_modules", "src-tauri/target")
MADE = {"build": ("dist", "src-tauri/gen"), "offline": ("src-tauri/target/core", "src-tauri/target/docs")}
CARGOS = {"build": "src-tauri/target", "offline": "src-tauri/target/core"}
WRITES = {"build": "build", "rust": "build", "offline": "offline"}
LINKS = {"src-tauri/target/core/tests": "../../tests", "src-tauri/target/docs": "../../docs"}
# Settings that differ from one shell to the next and that no check reads. Every other one counts.
CACHES = (".vite", ".vite-temp", ".vitest-cache")  # what the front-end checks keep in node_modules, gone with each install
HARMLESS = ("_", "SHLVL", "OLDPWD", "TRACEPARENT")
# Settings that name a file or folder which Claude itself writes to all the time.
TEMPORARY = ("HOME", "PWD", "TMPDIR", "TMP", "TEMP")  # name a folder that is in use for everything
WRITTEN = ("CLAUDE_CODE_DIAGNOSTICS_FILE", "CLAUDE_SESSION_INGRESS_TOKEN_FILE", "CLAUDE_CODE_CHILD_NOTES_DIR")
# Where the system's programs, libraries and settings are.
SYSTEM = ("/usr", "/etc")
PACKAGED = ("/usr/", "/etc/")
# Folders for what comes and goes while a machine runs.
PASSING = ("/proc/", "/sys/", "/dev/", "/run/", "/var/run/", "/var/lock/", "/var/log/", "/var/cache/", "/var/spool/", "/var/tmp/")
# In the home folder: the CLIs keep their sign-ins there, so only programs are opened.
PRIVATE = (".claude", ".codex")
# What cargo writes to in its home while it runs, apart from the packages it unpacks there.
CARGO_WRITES = (".global-cache", ".package-cache", ".package-cache-mutate", "registry/index", "registry/cache", "git/db")
SHELLS = ("sh", "bash", "dash", "ksh", "zsh")
# Commands that run what no word of a script names: text put together, or a program in another language.
HIDES = r"eval|alias|trap|xargs|env|busybox|[gmn]?awk|perl[\d.]*|python[\d.]*|ruby[\d.]*|php[\d.]*|lua[\d.]*|tclsh[\d.]*|node|deno|bun"
# Files that another program than a shell reads as code.
CODE = r"\.(py[a-z]*|pth|[cm]?[jt]sx?|rb|p[lm]|php|lua|cmake|mk|tcl|awk|groovy)$"
# What a settings file can't hold when it is only values: a way to load another file, a call, or a value put together.
LOADS = r"[$`\\(]|\b(include|source|require|import|load|extends|exec|eval|preset|plugins?)\b|^\s*\.\s"
# Variables that a shell sets itself, or a program on the way to a script.
RESET = r"(?i)(npm_|cargo|rust|node|init_cwd|vitest|tauri|bash|pwd$|oldpwd$|ifs$|random$|[ep]?p?uid$|hostname$|shell|lineno$|seconds$|opt|(mach|os|host)type$|ps\d$|path$|_$|shlvl$)"
ENTRY = r"(import [\w., ]+\s+)*from [\w.]+ import \w+\s+if __name__ == ['\"]__main__['\"]:\s+(sys\.argv\[0\] = [^\n]*\s+|if sys\.argv\[0\]\.endswith[^\n]*\s+(sys\.argv\[0\] = [^\n]*\s+)?|elif [^\n]*\s+)*sys\.exit\(\w+\(\)\)"
# The options for Node that load no file.
LOADS_NOTHING = (r"--(max-old-space-size|max-semi-space-size|stack-trace-limit)=\d+|--use-(openssl|bundled|system)-ca"
                 r"|--(no-)?(warnings|deprecation)|--enable-source-maps")
# Files in the folders above the checkout that cargo, npm, vite and others take their settings from.
ABOVE = r"^\.[a-z]+rc(\.[a-z]+)?$|(?i:config|^(cargo|package|rust-toolchain|\.env))"
PICTURES = {"restart": ["window-1.png", "window-2.png"]}
REPORTS = ("proof.json", "proof.md")
VERSIONED = ("package.json", "src-tauri/tauri.conf.json", "src-tauri/Cargo.toml")


def refuse_reason(environ, dirty, has_base, base):
    if environ.get("CLAUDE_CODE_REMOTE") != "true" and environ.get("COUNCIL_PROOF_CLOUD") != "1":
        return ("This doesn't look like a cloud container. The proof must never run on the user's computers.\n"
                "In a cloud worker that isn't recognised (Codex), set COUNCIL_PROOF_CLOUD=1.")
    if dirty:
        return "Commit your changes first: the proof is for a commit.\n" + dirty
    if not has_base:
        return f"Merge {base} into this branch first, so that what is proven is what will land."
    return None


def said(command):
    """A command's first line of output, or None when it can't run."""
    try:
        done = subprocess.run(command, cwd=ROOT / "src-tauri", capture_output=True, text=True, timeout=300)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return None if done.returncode else (done.stdout.strip().splitlines() or [""])[0]


def missing():
    """What keeps this container from running the proof, in words for whoever maintains it."""
    out = [f"{t} (not installed)" for t in TOOLS if not shutil.which(t)]
    # Asked, not looked up: rustup leaves a `cargo` on PATH that has no toolchain behind it.
    cargo = said(["cargo", "--version"])
    if not cargo:
        out.append("cargo (no working Rust toolchain)")
    node = said(["node", "--version"]) or ""
    if node and int(re.match(r"v(\d+)", node)[1]) < NODE:
        out.append(f"node {NODE} or newer (this is {node})")
    if shutil.which("pkg-config"):
        out += [f"{lib} (development library)" for lib in LIBRARIES if said(["pkg-config", "--exists", lib]) is None]
    if shutil.which("xvfb-run") and shutil.which("dbus-run-session") and said(window(["true"])) is None:
        out.append("a virtual display (xvfb-run inside dbus-run-session doesn't start)")
    free = shutil.disk_usage(ROOT).free / 1e9
    if not (ROOT / "src-tauri/target/debug").exists() and free < DISK_GB:
        out.append(f"{DISK_GB} GB of free disk (there is {free:.0f} GB)")
    # A Cargo.toml that can't even be read is the commit's own fault, not the container's: the checks
    # will fail on it. So is a Cargo.lock that doesn't fit it.
    if cargo and said(["cargo", "metadata", "--no-deps", "--format-version", "1"]) is not None:
        fetch = subprocess.run(["cargo", "fetch", "--locked"], cwd=ROOT / "src-tauri", capture_output=True, text=True)
        if fetch.returncode and "--locked" not in fetch.stderr:
            out.append("the locked Rust crates (not downloaded, and they can't be downloaded now)")
    return out


def environment():
    """What the checks ran with, so two reports that disagree can be compared."""
    system = Path("/etc/os-release").read_text() if Path("/etc/os-release").exists() else ""
    name = re.search(r'^PRETTY_NAME="?([^"\n]*)', system, re.M)
    return ", ".join([name[1] if name else "unknown system", said(["rustc", "--version"]) or "no rustc",
                      f"node {said(['node', '--version'])}", f"WebKitGTK {said(['pkg-config', '--modversion', 'webkit2gtk-4.1'])}",
                      *(["in Council's Docker image"] if INSIDE else [])])


def note_run(run_id, commit, outcome):
    """Keep how a run is going, beside the results that the next run clears. The last line for a run counts."""
    with open(EARLIER, "a") as runs:
        # A new line first: an exit can leave half a line behind.
        runs.write("\n" + json.dumps({"run": run_id, "commit": commit, "outcome": outcome}) + "\n")


def earlier(run_id, commit):
    """How the other runs of this commit in this container went, oldest first."""
    runs = {}
    for line in EARLIER.read_text().splitlines() if EARLIER.exists() else []:
        try:
            entry = json.loads(line)
            if entry["commit"] == commit and entry["run"] != run_id:
                runs[entry["run"]] = entry["outcome"]
        except (ValueError, KeyError, TypeError):
            continue  # cut off while it was written
    return list(runs.values())


def identity(environ):
    """This worker, in this container, on this checkout, as one value. None when any part of it is unknown:
    then nothing is reused. A reviewer is another worker in another container, so an author's passes are
    never there for a review, and a copied checkout, home folder or container image doesn't bring them."""
    try:
        boot = Path("/proc/sys/kernel/random/boot_id").read_text().strip()
        folder = os.stat((ROOT / git("rev-parse", "--git-dir")).resolve())
    except (OSError, subprocess.CalledProcessError):
        return None
    # Claude cloud names both. Codex cloud names neither, and the Docker image is a new container each time.
    parts = [boot, socket.gethostname(), environ.get("CLAUDE_CODE_REMOTE_SESSION_ID"), environ.get("CLAUDE_CODE_CONTAINER_ID"),
             str(ROOT), folder.st_dev, folder.st_ino, os.getuid()]
    if INSIDE or not all(str(p or "") for p in parts[:5]):
        return None
    return hashlib.sha256("\n".join(map(str, parts)).encode()).hexdigest()


def marks(path):
    """What tells one state of a file from another without reading it. The time of its last change can't be set, so
    a file put in its place with the same size and date shows, too."""
    about = os.lstat(path)
    if stat.S_ISLNK(about.st_mode) and not os.path.realpath(path).startswith(("/proc/", "/sys/", "/dev/")) and os.path.exists(path):
        return os.readlink(path), marks(os.path.realpath(path))
    return about.st_mode, about.st_size, about.st_mtime_ns, about.st_ctime_ns, about.st_ino


def contents(path):
    """Where a file really is, who may do what with it, and what it holds, as a hash; of a huge one, its marks. None when
    there is no such file, and OSError when that can't be told."""
    try:
        about = os.stat(path)
    except (FileNotFoundError, NotADirectoryError):
        return None
    if not stat.S_ISREG(about.st_mode):
        return None
    held = marks(path) if about.st_size > 1 << 26 else hashlib.sha256(Path(path).read_bytes()).hexdigest()
    return os.path.realpath(path), allowed(about), held


def allowed(about):
    """Who may read, write and run a file, or list and enter a folder."""
    return stat.S_IMODE(about.st_mode), about.st_uid, about.st_gid


def tree(folder, *skip):
    """The marks of every file below a folder, and the links in it to folders, which are not followed, and to programs,
    libraries and Node's packages somewhere else. OSError when a part of it can't be looked at: a check could still read a file there by its name."""
    if not os.path.lexists(folder):
        return [(folder, "missing")], []

    def closed(error):
        raise error
    found, links = [(folder, allowed(os.stat(folder)))], []
    for at, folders, files in os.walk(folder, onerror=closed):
        folders[:] = sorted(f for f in folders if os.path.join(at, f) not in skip)
        found += [(os.path.join(at, f), marks(os.path.join(at, f))) for f in sorted(files) if os.path.join(at, f) not in skip]
        links += [os.path.join(at, f) for f in folders if os.path.islink(os.path.join(at, f))]
        links += [link for f in files if os.path.islink(link := os.path.join(at, f)) and leads_out(link, folder)]
        found += [(os.path.join(at, f), allowed(os.lstat(os.path.join(at, f)))) for f in folders]
    return found + [(link, os.readlink(link)) for link in links], links


def leads_out(link, folder):
    """Whether a link leads to a file outside the folder that loads what lies beside it: a program, a library, a package."""
    real = os.path.realpath(link)
    if real.startswith(os.path.realpath(folder) + "/") or not os.path.isfile(real):
        return False
    return bool(packages_of(real) or os.access(real, os.X_OK) or ".so" in os.path.basename(real))


def packages_of(path):
    """The outermost folder of Node packages that a file or folder really lies in, or None. What lies there can load
    all that lies beside it."""
    before, inside, _ = os.path.realpath(path).partition("/node_modules/")
    return before + "/node_modules" if inside else None


def named_paths(value, *folders):
    """Every file and folder that a setting names, alone, in a list or behind a flag, also with spaces in its name.
    What a name could mean in more than one way counts in each. A relative one starts from one of these
    folders, or from where the checks run."""
    found = {value} if os.path.exists(value) else set()
    ends = [m.start() for m in re.finditer(r"[\s:=,;\"'()\[\]{}]|$", value)]
    # Where a path can begin: not in the middle of one, but right behind a flag like -I.
    for start in (m.start() for m in re.finditer(r"(?:(?<![\w./~-])|(?<=:-)|(?<=[\s:=,;\"']-[A-Za-z])|(?<=^-[A-Za-z])|(?<=system))(?:~?/|\.\.?/)", value)):
        for end in (e for e in ends if start < e < start + 4096):
            path = value[start:end]
            for at in [os.path.expanduser(path)] if path[0] in "/~" else [os.path.join(folder, path) for folder in folders or (ROOT, ROOT / "src-tauri")]:
                if os.path.exists(at):
                    found.add(at)
    return found


PYTHON = """import json, os, site, sys
print(json.dumps([sys.version, sys.executable, [sys.prefix, sys.exec_prefix, sys.base_prefix, sys.base_exec_prefix,
                  site.getusersitepackages(), *site.getsitepackages(), *filter(None, sys.path)]]))"""


def tool_folders(environ):
    """The folders that hold the tools, and what they come with: a version alone doesn't say that they are the same."""
    sysroot = answers(["rustc", "--print", "sysroot"])
    node = shutil.which("node")
    # Python runs a file it finds among its packages (usercustomize, sitecustomize, *.pth) before anything else.
    pythons = [answers([python, "-B", "-c", PYTHON]) for python in dict.fromkeys((sys.executable, shutil.which("python3"))) if python]
    if not sysroot or not node or None in pythons:
        return None
    cargo = Path(environ.get("CARGO_HOME") or Path.home() / ".cargo")
    return [*SYSTEM, sysroot, str(Path(node).resolve().parents[1]), str(cargo / "registry/src"), str(cargo / "git/checkouts"),
            # Where Node looks for a package last of all.
            *(str(Path.home() / f) for f in (".node_modules", ".node_libraries")),
            *(folder for python in pythons for folder in json.loads(python)[2])]


def cargo_settings(environ):
    """The settings files that cargo reads for this checkout, wherever they are."""
    places = [folder / ".cargo" for folder in (ROOT / "src-tauri", ROOT, *ROOT.parents)] + [Path(environ.get("CARGO_HOME") or Path.home() / ".cargo")]
    return [place / name for place in places for name in ("config.toml", "config") if os.path.lexists(place / name)]


class Unknown(ValueError):
    """Something that the checks can use can't be compared, so nothing may be reused."""


@functools.lru_cache(None)
def came_with(path):
    """Whether a script is the container's own: part of its image, of a system package, or put there by Claude. Those
    only start what came with them. Files of an image have times in whole seconds, from before the machine started, and
    nobody can set the time that counts here. Any other script has to be understood word by word."""
    changed = os.stat(path).st_ctime_ns
    if changed % 10**9 == 0 and changed / 10**9 < time.time() - float(Path("/proc/uptime").read_text().split()[0]):
        return True
    if path.startswith(str((Path.home() / ".claude/rm-guard").resolve()) + "/"):  # hands on to the next `rm` on the PATH
        return True
    return path.startswith(PACKAGED) and not path.startswith("/usr/local/") and answers(["dpkg-query", "-S", path]) is not None


def words(path, text, environ):
    """What a shell script names: the words of its commands, and the folders it goes to, as the shell itself would read
    them. Nothing is run to find out. Unknown when a word only comes about when the script runs, or can be anything."""
    def no(why):
        raise Unknown(f"{path} {why}")
    text = re.sub(r"(?m)^\s*#.*$", "", text)
    if "\\\n" in text and "'" in text or re.search(r"""`|[@!+?*]\(|\w\([^)]|["'\\]#""", text):
        no("can't be read for certain")
    lexer = shlex.shlex(text.replace("\\\n", ""), posix=True, punctuation_chars="();<>|&\n")
    lexer.whitespace, lexer.whitespace_split, lexer.commenters = " \t", True, ""
    try:
        tokens = list(lexer)
    except ValueError:
        no("can't be read for certain")
    local = set(re.findall(r"([A-Za-z_]\w*)\+?=", text)) | {w for w in tokens if re.fullmatch(r"[A-Za-z_]\w*", w)}
    found, places, comment, before = [], [str(ROOT), str(ROOT / "src-tauri")], False, "\n"
    for token in tokens:
        operator = not token.strip("();<>|&\n")
        if operator and "\n" in token:
            comment = False
        if not operator and "\n" in token:  # also behind a #, where a quote is only a letter
            no("holds a text of more than one line")
        if comment or token.startswith("#"):
            comment = True
            continue
        if operator:
            if "<" in token or ">(" in token or re.search(r"(?<!\|)\|(?!\|)", token):
                no("hands on what isn't in its words")
            before = token
            continue
        name, value = re.fullmatch(r"(?:([A-Za-z_]\w*)\+?=)?(.*)", token, re.S).groups()
        if name in ("IFS", "CDPATH", "GLOBIGNORE"):
            no(f"sets {name}")
        if name == "PATH":
            parts = [part for part in value.split(":") if part not in ("$PATH", "${PATH}")]
            if any(not part.startswith("/") for part in parts):
                no("puts something unknown on the PATH")
            value = ":".join(parts)
        if value not in ("$@", "$*", "$#", "$?", "$$", "$!") and not re.fullmatch(r"\$[1-9]", value):
            for used in re.findall(r"\$(?:\{(\w+)\}|(\w+))", value):
                used = used[0] or used[1]
                held = environ.get(used)
                if held is None or used in local or re.match(RESET, used) or re.search(r"[\s*?\[\]{}~$\\]", held):
                    no(f"uses {used}, which can be anything")
                value = value.replace("${" + used + "}", held).replace(f"${used}", held)
            if value.startswith("~/") or value == "~":
                found.append(value)
                value = os.path.expanduser(value)
            if value not in ("[", "]", "[[", "]]", "{", "}") and re.search(r"[$*?\[\]{}~]", value):
                no("puts a name together when it runs")
        command = os.path.basename(value)
        if re.fullmatch(HIDES, command) and not (name or before in ("=", "!=", "==")):
            no(f"starts {command}")
        if os.path.basename(before) in SHELLS and value.startswith("-") or before == "set" and not re.fullmatch(r"[-+][a-zA-Z]+", value) or before in (".", "source") and "/" not in value:
            no("runs what isn't in its words")
        if before in ("cd", "pushd"):
            places += [os.path.normpath(os.path.join(place, value)) for place in places]
            if len(places) > 64:
                no("goes to too many folders")
        else:
            found.append(value)
        before = token
    return found, places


def node_loads(options):
    """Whether these options for Node can make it load a file. What that loads in its turn can't all be followed."""
    return any(not re.fullmatch(LOADS_NOTHING, option) for option in options.split())


def installed_with(path):
    """The folder that a program or library was installed in with all it comes with, as far as its place tells."""
    folder = os.path.dirname(path)
    for up in [Path(folder), *Path(folder).parents]:
        if (up / "package.json").is_file():
            return str(up)
    return os.path.dirname(folder) if os.path.basename(folder) in ("bin", "sbin", "lib", "lib64", "libexec") else folder


def libraries(program, environ):
    """The libraries that a program is linked with, as the system's loader finds them, and all it says of them."""
    said = subprocess.run(["/usr/bin/ldd", program], capture_output=True, text=True, env={"PATH": os.defpath, **environ, "LC_ALL": "C"})
    if said.returncode and "not a dynamic executable" not in said.stdout + said.stderr:
        raise Unknown(f"no libraries known of {program}")
    return re.findall(r"(?:=> |^\s*)(/\S+) \(0x", said.stdout, re.M), re.sub(r"\(0x\w+\)", "", said.stdout)


class Trail:
    """All that settings, programs on the PATH and links lead to, one from the other: settings files name programs,
    a wrapper starts another one, and each loads what was installed beside it. Unknown when a step can't be followed."""

    def __init__(self, environ, busy):
        self.environ, self.busy = environ, busy
        self.files, self.folders, self.said, self.seen, self.todo, self.npm = set(), set(), [], set(), [], set()

    def add(self, path, kind):
        """`kind` is "own" for the checkout's settings files, "npm" for npm's, "setting" for what those and variables name,
        "program" for what can be run, "named" for what a script names, "loose" when that script is the container's, and "beside" for what a link in a folder leads to, but nobody runs."""
        self.todo.append((str(path), "npm" if str(path).endswith("npmrc") or str(path) in self.npm else kind))

    def follow(self):
        while self.todo:
            path, kind = self.todo.pop()
            path = os.path.join(os.path.realpath(os.path.dirname(path)), os.path.basename(path))  # one name for each
            if (path, kind) in self.seen:
                continue
            self.seen.add((path, kind))
            if os.path.isdir(path):
                self.folder(path, kind)
            elif os.path.isfile(path):
                self.file(path, kind)

    def folder(self, path, kind):
        real = os.path.realpath(path)
        if kind == "loose" or Path(real).is_relative_to(ROOT):
            return
        if kind == "named" and (real in self.busy or f"{real}/".startswith(PASSING) or self.private(real)):
            raise Unknown(f"a script uses {path}, which can't be compared")
        self.folders.add(path)
        if real.startswith(PACKAGED) and not real.startswith("/usr/local/"):
            return
        self.add(os.path.join(path, "etc/npmrc"), "npm")  # where npm looks when this is its prefix
        for entry in os.scandir(path):  # it can be put on the PATH
            if entry.is_file() and os.access(entry.path, os.X_OK):
                self.add(entry.path, "program")

    def file(self, path, kind):
        real = os.path.realpath(path)
        if real.startswith(("/proc/", "/sys/", "/dev/")):
            return
        inside = Path(real).is_relative_to(ROOT)
        if inside and (kind not in ("own", "npm") or Path(real).is_relative_to(ROOT / "node_modules")):
            return  # compared with the commit, as left behind or as the installed packages
        if self.private(real) and not os.access(real, os.X_OK):
            if kind in ("named", "program"):
                raise Unknown(f"a script uses {path}, which is never opened")
            if kind != "loose":
                self.said.append((path, marks(real)))
            return
        if not inside and (kind in ("npm", "setting") or not real.startswith(PACKAGED)):  # the system's are all looked at anyway
            self.files.add(path)
        with open(real, "rb") as file:
            start = file.read(4096)
        script, program = start.startswith(b"#!"), start.startswith(b"\x7fELF")
        if program or script and kind != "beside":
            kind = "program"
        ours = came_with(real)
        if kind in ("program", "named", "beside") and not real.startswith(PACKAGED):
            home = installed_with(real)
            if home not in self.busy and not f"{home}/".startswith(PASSING) and not self.private(real):
                self.folders.add(home)
            for up in Path(real).parents:  # where Node looks for packages from there
                if (up / "node_modules").is_dir():
                    self.folders.add(str(up / "node_modules"))
        if program:
            if not real.startswith(PACKAGED) or not ours:
                found, said = libraries(real, self.environ)
                self.said.append((path, said))
                for library in found:
                    if not library.startswith(("/lib/", "/lib64/", *PACKAGED)):
                        self.files.add(library)
                        if installed_with(os.path.realpath(library)) not in self.busy:
                            self.folders.add(installed_with(os.path.realpath(library)))
            return
        if b"\0" in start or kind in ("loose", "beside"):
            return
        if os.path.getsize(real) > 1 << 22:
            if ours:
                return
            raise Unknown(f"{path} is too long to be read")
        text = Path(real).read_text(errors="surrogateescape")
        if ("text", real, kind) in self.seen or kind == "program" and not script and ours:
            return
        self.seen.add(("text", real, kind))
        if kind in ("program", "named"):
            self.script(path, text, ours, script)
        else:
            self.settings(path, text, kind, ours)

    def private(self, path):
        return any(Path(path).is_relative_to((Path.home() / folder).resolve()) for folder in PRIVATE)

    def script(self, path, text, ours, first_line):
        """Follow what a script names."""
        if ours:
            # Only the files in it that aren't the container's own can lead anywhere else.
            for line in text.splitlines() if len(text) < 1 << 18 else []:
                for named in named_paths(line, os.path.dirname(path)) if "/" in line else ():
                    if os.path.isfile(named) and not named.startswith(PASSING):
                        self.add(named, "loose")
            return
        interpreter = text.split("\n", 1)[0][2:].split() if first_line else ["/bin/sh"]
        if interpreter and os.path.basename(interpreter[0]) == "env":
            interpreter = interpreter[1:]
        if len(interpreter) != 1 and not (len(interpreter) == 2 and re.fullmatch(r"-[a-z]", interpreter[1])):
            raise Unknown(f"{path} is run in a way that can't be followed")
        self.add(interpreter[0], "named")
        if os.path.basename(interpreter[0]) not in SHELLS or re.search(CODE, path):
            body = re.sub(r"(?m)^\s*(#|//).*$", "", text).strip()
            # The ones that Python's installers write for a package do nothing but start it.
            if body and not (re.fullmatch(r"python[\d.]*", os.path.basename(interpreter[0])) and re.fullmatch(ENTRY, body)):
                raise Unknown(f"{path} isn't a shell script, so what it starts isn't known")
            return
        found, places = words(path, text, self.environ)
        gone = places[2:]
        self.folders |= {place for place in gone if os.path.isdir(place) and os.path.realpath(place) not in self.busy and not Path(place).is_relative_to(ROOT) and not f"{place}/".startswith(PASSING)}
        for word in found:
            if re.search(r"(?i)node[-_]options=", word) and node_loads(word.split("=", 1)[1]):
                raise Unknown(f"{path} makes Node load something first")
            for named in {os.path.join(place, word) for place in places if "/" in word or gone} | (named_paths(word, *places) if "/" in word else set()):
                if named.strip("/."):
                    self.add(named, "named")

    def settings(self, path, text, kind, ours):
        """Follow what a settings file names. Only npm fills in variables in a way that is known here."""
        for line in text.splitlines():
            if kind == "npm":
                line = re.sub(r"\$\{(\w+)\}", lambda m: self.environ.get(m[1], m[0]), line)
                options = re.search(r"""(?i)node[-_]options["']?\s*[:=]\s*(.*)""", line)
                if options and node_loads(options[1].strip("\"' ")) or not ours and re.search(r"[$\\]", line):
                    raise Unknown(f"{path} sets something that can't be followed")
            elif kind == "setting" and not ours and re.search(LOADS, line):
                raise Unknown(f"{path} can load other files")
            if "/" in line:
                for named in named_paths(line) | named_paths(line, os.path.dirname(path)):
                    # A name of nothing but slashes is a comment, or a part of a pattern, not the whole disk.
                    if named.strip("/."):
                        self.add(named, "setting")


def surroundings(environ):
    """Everything outside the checkout that a check's result can hang on, as one value: this script, the tools
    and system packages, all settings, and the files those name. None when a part of it can't be known."""
    tools = [answers(c) for c in (["rustc", "-vV"], ["cargo", "--version"], ["node", "--version"], ["npm", "--version"],
                                  ["cc", "--version"], ["pkg-config", "--modversion", *LIBRARIES])]
    # Every installed package with its version. Where there is no dpkg, the tools above have to do.
    packages = answers(["dpkg-query", "-W"]) if shutil.which("dpkg-query") else "no dpkg"
    git_settings, folders = answers(["git", "-C", str(ROOT), "config", "--list", "--show-scope", "-z"]), tool_folders(environ)
    if None in tools or packages is None or git_settings is None or folders is None:
        return None
    # In turn: where it is set, and "name\nvalue". Pushing a branch writes the ones about branches.
    parts = git_settings.split("\0")
    git_settings = [pair for pair in zip(parts[::2], parts[1::2]) if not pair[1].startswith(("branch.", "remote."))]
    settings = sorted((k, v) for k, v in environ.items() if k not in HARMLESS)
    # Settings for cargo can put any program or folder in place of another, and those can name more in their turn.
    # Nothing here follows all of that, so nothing is reused while there are any.
    if cargo_settings(environ):
        return None
    rustup = Path(environ.get("RUSTUP_HOME") or Path.home() / ".rustup")
    try:
        files = [Path(__file__), rustup / "settings.toml", Path.home() / ".npmrc",
                 ROOT / git("rev-parse", "--git-path", "info/attributes")]
        for folder in ROOT.parents:
            if (folder / "node_modules").exists():
                return None  # packages from there can stand in for this checkout's own
            files += [*(f for f in sorted(folder.iterdir()) if re.search(ABOVE, f.name) and f.is_file())]
        # The checkout's own settings are compared with the commit, but not the files outside it that they name.
        own = [f for folder in (ROOT, ROOT / "src-tauri") if folder.is_dir() for f in sorted(folder.iterdir()) if re.search(ABOVE, f.name) and f.is_file()]
        if any(not os.path.isabs(f) for f in environ.get("PATH", "").split(os.pathsep)):
            return None  # it stands for whatever folder a check is in
        found = [(f, os.listdir(f) and [(e.name, marks(e.path)) for e in sorted(os.scandir(f), key=lambda e: e.name)])
                 for f in environ.get("PATH", "").split(os.pathsep) if os.path.isdir(f)]
        # A folder that holds the checkout, the home folder or everyone's passing files can't be looked at whole.
        busy = {str(up) for f in (ROOT, Path.home(), Path(tempfile.gettempdir())) for up in (f.resolve(), *f.resolve().parents)}
        if any(node_loads(v) for k, v in settings if k.lower().replace("-", "_").strip("_") in ("node_options", "npm_config_node_options")):
            return None
        named = [v for k, v in settings if k not in ("PATH", *WRITTEN, *TEMPORARY)] + [value for _, value in git_settings]
        trail = Trail(environ, busy)
        npm = Path(shutil.which("node")).resolve().parents[1]
        for file in own:
            trail.add(file, "own")
        # Every shell reads these before a script.
        for name in ("BASH_ENV", "ENV"):
            if environ.get(name):
                trail.add(environ[name], "named")
                named = [v for v in named if v != environ[name]]
                if not os.path.isabs(environ[name]) or re.search(r"[$`*?\[~]", environ[name]):
                    return None
        trail.npm |= {v for k, v in settings if re.sub("[-_]", "", k.lower()) in ("npmconfiguserconfig", "npmconfigglobalconfig")}
        for file in [*files[1:], *sorted({path for v in named for path in named_paths(v) | named_paths(v.replace("\\ ", " "))}), npm / "etc/npmrc", npm / "lib/node_modules/npm/npmrc"]:
            trail.add(file, "setting")
        for folder, marked in found:
            if not os.path.realpath(folder).startswith(PACKAGED):
                trail.add(folder, "program")
                trail.folders |= {up for up in [installed_with(os.path.realpath(folder) + "/x")] if up not in busy}
            for name, _ in marked:
                if os.path.isfile(program := os.path.join(folder, name)) and os.access(program, os.X_OK):
                    trail.add(program, "program")
        # Links are followed, too. Each folder is looked at once, so a circle of links ends.
        walked = []
        while folders or trail.todo:
            trail.follow()
            folders += sorted(trail.folders)
            trail.folders.clear()
            if not folders:
                break
            folder = folders.pop(0)
            real = packages_of(folder) or os.path.realpath(folder)
            if real in busy or real.startswith(("/proc", "/sys", "/dev")):
                return None
            if any(Path(real).is_relative_to(done) for done in walked):
                continue
            walked.append(real)
            if os.path.isfile(real):  # packages can come in one file, too
                found.append((real, contents(real)))
                continue
            if Path(real).is_relative_to(ROOT):
                continue  # compared with the commit, or as left behind
            cargo = os.path.realpath(environ.get("CARGO_HOME") or Path.home() / ".cargo")
            below, links = tree(real, *(os.path.join(cargo, name) for name in CARGO_WRITES))
            found.append((real, below))
            for link in links:
                if os.path.isfile(link):
                    trail.add(link, "program" if os.access(link, os.X_OK) else "beside")
                else:
                    folders.append(os.path.realpath(link))
        found += sorted(trail.said)
        files += sorted(trail.files - {str(f) for f in files})
        files = [(str(f), contents(f)) for f in files]
    except (OSError, ValueError, subprocess.CalledProcessError):
        return None
    # Only ever as a hash: settings can hold passwords.
    return hashlib.sha256(repr((tools, packages, git_settings, sys.version, os.uname().machine, settings, files, found)).encode()).hexdigest()


def files_in(folder, *skip):
    """(path, mode as git writes it, contents, who may use it) of everything in a folder, and ValueError for what is no
    file."""
    for entry in sorted(os.scandir(ROOT / folder), key=lambda e: e.name):
        path = os.path.relpath(entry.path, ROOT)
        if entry.is_symlink():
            yield path, "120000", os.fsencode(os.readlink(entry.path)), None
        elif path in skip:
            continue
        elif entry.is_dir():
            yield path, "folder", b"", allowed(entry.stat())
            yield from files_in(path, *skip)
        elif entry.is_file():
            yield path, "100755" if entry.stat().st_mode & stat.S_IXUSR else "100644", Path(entry.path).read_bytes(), allowed(entry.stat())
        else:
            raise ValueError(f"{path} is no file")


def made_files(name):
    """What a check has made in place, and what cargo keeps for it, as one value each. None when that can't be known. Cargo
    goes by a file's date, so a file changed there by anything else can go unnoticed by it."""
    found = []
    # The folder of one check can lie in that of another.
    others = [folder for check in CARGOS if check != name for folder in (CARGOS[check], *MADE[check]) if not (ROOT / CARGOS[name]).is_relative_to(ROOT / folder)]
    try:
        for made in MADE[name]:
            here = ROOT / made
            if here.is_dir() and not here.is_symlink():
                found.append((made, "folder", "", allowed(here.stat())))
                found += [(path, mode, hashlib.sha256(data).hexdigest() if mode != "120000" else os.fsdecode(data), who)
                          for path, mode, data, who in files_in(made, f"{CARGOS[name]}/target")]
            elif os.path.lexists(here):
                found.append((made, "120000", os.readlink(here), None))
        kept, links = tree(str(ROOT / CARGOS[name]), *(str(ROOT / f) for f in others), *map(str, (OUT, LOCK, RUN_LOG, EARLIER)))
        links = [(path, to) for path, mode, to, _ in found if mode == "120000"] + [(os.path.relpath(link, ROOT), os.readlink(link)) for link in links]
    except (OSError, ValueError):
        return None
    if any(LINKS.get(path) != to for path, to in links):
        return None  # it can stand for anything
    return tuple(hashlib.sha256(repr(part).encode()).hexdigest() for part in (found, kept))


def left_behind(made):
    """What the runs here have left for the next one, as one value. None when a part of it isn't known."""
    return None if None in made.values() else hashlib.sha256(repr(sorted(made.items())).encode()).hexdigest()


def packages():
    """The installed npm packages: what they hold, which is the same after each install, and their marks, which show any
    change since this one. None when that can't be known."""
    folder = ROOT / "node_modules"
    if not os.path.lexists(folder):
        return "missing", "missing"
    if folder.is_symlink():
        return None
    skip = [f"node_modules/{name}" for name in CACHES]
    try:
        held = []
        for path, mode, data, who in files_in("node_modules", *skip):
            if mode == "120000" and not os.path.realpath(ROOT / path).startswith(os.path.realpath(folder) + os.sep):
                return None  # it can stand for anything
            held.append((path, mode, hashlib.sha256(data).hexdigest(), who))
        return tuple(hashlib.sha256(repr(part).encode()).hexdigest() for part in (held, tree(str(folder), *(str(ROOT / f) for f in skip))))
    except (OSError, ValueError):
        return None


def other_files(commit):
    """What is in the checkout that neither the commit nor a run put there, as one value, whatever git was told to
    ignore. None when that can't be known, or when a file of the commit isn't exactly as committed. Git's own answer
    can be off: it can be told not to look at a file, and it trusts a file's time."""
    listed = subprocess.run(["git", "--no-replace-objects", "ls-tree", "-r", "-z", "--full-tree", commit], cwd=ROOT, capture_output=True)
    committed, other = {}, []
    for line in listed.stdout.split(b"\0")[:-1]:
        about, path = line.split(b"\t", 1)
        committed[os.fsdecode(path)] = about.decode().split()[::2]  # mode and name
    folders = {str(parent) for path in committed for parent in Path(path).parents}
    try:
        for path, mode, data, who in files_in("", *RENEWED, *MADE["build"]):
            if mode == "120000":
                return None  # it can stand for anything, also when the commit has it: what it points to isn't compared
            if path in committed:
                named = hashlib.new("sha256" if len(committed[path][1]) == 64 else "sha1", b"blob %d\0" % len(data) + data).hexdigest()
                if committed.pop(path) != [mode, named]:
                    return None
            elif path not in folders:
                other.append((path, mode, hashlib.sha256(data).hexdigest(), who))
            # The commit says no more than whether its owner may run a file. Anything else but the usual counts.
            if who and (who[0] & 0o7700 != (0o600 if mode == "100644" else 0o700) or who[1] != os.geteuid()):
                other.append((path, who))
    except (OSError, ValueError):
        return None
    # What is left of the commit isn't in the checkout.
    return None if listed.returncode or committed else hashlib.sha256(repr(other).encode()).hexdigest()


def record(entry):
    """Add a line to the record of runs. Whether it was written."""
    try:
        STORE.mkdir(parents=True, exist_ok=True)
        with open(STORE / "runs.jsonl", "a") as runs:
            runs.write("\n" + json.dumps(entry) + "\n")  # a new line first, as in note_run
        return True
    except OSError:
        return False


def listed_runs():
    """The checkout's own list of runs, in order: [run, how it ended, its commit]. None stands for anything there that a run
    doesn't write: a line that can't be read, or lines out of order, such as a pass after a failure."""
    runs, seen, failed = [], set(), False
    try:
        lines = EARLIER.read_text().splitlines()
    except (OSError, ValueError):
        lines = []
    for line in filter(str.strip, lines):
        try:
            entry = json.loads(line)
            run, outcome, commit = str(entry["run"]), str(entry["outcome"]), str(entry["commit"])
        except (ValueError, KeyError, TypeError):
            runs.append(None)
            continue
        if run not in seen and outcome == "cut off":  # the first line of a run
            seen.add(run)
            runs.append([run, outcome, commit])
            failed = False
        elif runs and runs[-1] and runs[-1][::2] == [run, commit] and runs[-1][1].endswith("cut off") and not (failed and outcome == "PASS"):
            runs[-1][1] = outcome
            failed = outcome.startswith("FAIL")
        else:
            runs.append(None)
    return runs


def reported(entry, start, passes, latest):
    """How a run ended by its own saved report, in the words of the checkout's list, and its commit. ValueError unless
    everything that is said of it in one place is the same in the others: its commit, which checks it ran, which of
    them passed, and where the others were taken from. Each check is told of once, as run or as reused, and one that a
    run left out must be the newest result that check had by then: a pass. `passes`: the reports of the runs before it, and
    `latest`: the run of each check's newest pass, or None. This one is added to both."""
    text, words = ((STORE / "runs" / str(entry["run"]) / name).read_bytes() for name in ("proof.json", "proof.md"))
    result = json.loads(text)
    ran, reused = {s["name"]: s for s in result["steps"]}, result.get("reused", [])
    passed = {n: (s["detail"], s["seconds"]) for n, s in ran.items() if s["pass"] and n in STEPS}
    failed = [s["name"] for s in result["steps"] if not s["pass"]]
    if (hashlib.sha256(text).hexdigest() != entry["report"]["proof.json"] or words.decode() != report(result)
            or result["run"] != entry["run"] or not result["commit"] == entry["commit"] == start["commit"]
            or not result["tree"] == entry["tree"] == git("rev-parse", "--verify", f"{result['commit']}^{{tree}}")
            or result["pass"] == bool(failed) or len(ran) != len(result["steps"])
            or not told_once(result, start["fresh"])
            or {n: (p["detail"], p["seconds"]) for n, p in entry["passed"].items()} != (passed if entry["sealed"] is True else {})):
        raise ValueError("the record and the report differ")
    for s in reused:
        commit, tree, held = passes.get(s["run"], (None, None, {}))
        if latest.get(s["name"]) != s["run"] or (commit, tree, held.get(s["name"])) != (s["commit"], s["tree"], (s["detail"], s["seconds"])):
            raise ValueError("it took a pass that isn't the newest one, or not as that run had it")
        diff = subprocess.run(["git", "--no-replace-objects", "diff-tree", "-r", "--no-renames", "-z", "--name-only", "--end-of-options", s["commit"], result["commit"]],
                              cwd=ROOT, capture_output=True, text=True, errors="surrogateescape", check=True).stdout
        if any(s["name"] in reaches(path) for path in diff.split("\0")[:-1]):
            raise ValueError("it took a pass from before a change that the check can read")
    latest.update({name: entry["run"] if name in entry["passed"] else None for name in start["fresh"]})
    passes[entry["run"]] = result["commit"], result["tree"], passed
    return f"FAIL ({', '.join(failed)})" if failed else "PASS", result["commit"]


def told_once(result, fresh):
    """Whether a report tells of every check exactly once: of those it ran as steps, and of the others as reused. Only
    when the packages couldn't be installed did none of them run, and nothing is reused then."""
    steps, reused = {s["name"]: s["pass"] for s in result["steps"]}, [s["name"] for s in result.get("reused", [])]
    if steps == {"packages": False}:
        return not reused and sorted(fresh) == sorted(STEPS)
    # Two more can be there, and only to say that something is wrong.
    ran = [name for name, passed in steps.items() if passed is not False or name not in ("unchanged", "relied on")]
    if result.get("retry") and sorted(result["why"]) != sorted(fresh):
        return False  # it gives a reason for each check that it ran
    return (sorted(ran + reused) == sorted(STEPS) and sorted(ran) == sorted(fresh)
            and all(passed is True or passed is False for passed in steps.values()))


def last_runs(run_id, mine, around, other, left, installed):
    """For each check, how it last ran here: its pass (a dict), when that can still be relied on, or else why
    not (a sentence). Only a check's last run counts: an older pass says nothing once it has failed since, or
    was started again and never finished. Every run is written down in two places, the checkout's list and the
    record. From a pass on, both must tell of the same runs in the same order, and of each run what its own report
    says: what is missing, out of place or different may have been a failure."""
    last, begun, open_run, ended, reports, earlier_passes, latest = {}, [], None, None, {}, {}, {}
    damaged = "the record of earlier runs here is damaged or not whole"
    try:
        lines = (STORE / "runs.jsonl").read_text().splitlines()
    except (OSError, ValueError):
        lines = []
    for line in filter(str.strip, lines):
        ended = None
        try:
            entry = json.loads(line)
            run = str(entry["run"])
            if entry["event"] == "start":
                if run in begun or entry["after"] != (begun[-1] if begun else None):
                    last, latest = dict.fromkeys(STEPS, damaged), {}  # a run is missing in between
                if open_run:  # the one before never ended, so nothing says what it ran
                    last, latest = dict.fromkeys(STEPS, "an earlier run here was cut off"), {}
                begun.append(run)
                open_run = entry
                last.update(dict.fromkeys(map(str, entry["fresh"]), "its last run here was cut off"))
                continue
            start, open_run = open_run, None  # only the run that began last can end, and once
            if start["run"] != run:
                raise ValueError("another run ended")
            passes, files = entry["passed"], entry["report"]
            reports[run] = reported(entry, start, earlier_passes, latest)
            for name in start["fresh"]:
                passed = passes.get(name)
                if entry["sealed"] is not True:
                    last[name] = "the checkout or the tools changed while it last ran"
                elif not passed:
                    last[name] = "it did not pass the last time it ran here"
                elif not all(passes.get(maker) for maker in NEEDS.get(name, [])):
                    last[name] = "it last ran without what it needs from another check"
                elif not {f"{name}.log", *PICTURES.get(name, [])} <= set(passed["files"]) or set(files) != set(REPORTS):
                    last[name] = "its last run here left no whole report, log or pictures"
                elif not mine or entry["identity"] != mine:
                    last[name] = "its last pass is not this worker's, in this container, on this checkout"
                elif not around or entry["surroundings"] != around:
                    last[name] = "the tools, system packages, settings or this script changed since its last pass"
                elif not other or entry["other"] != other:
                    last[name] = "files that aren't part of the commit changed since its last pass"
                elif not installed or entry["packages"] != installed[0]:
                    last[name] = "the installed npm packages aren't the ones it last passed with"
                else:
                    last[name] = {"commit": str(entry["commit"]), "tree": str(entry["tree"]), "run": run, "detail": str(passed["detail"]),
                                  "seconds": int(passed["seconds"]), "files": {str(k): str(v) for k, v in {**files, **passed["files"]}.items()}}
            ended = entry["left"]
        except (OSError, ValueError, KeyError, TypeError, AttributeError, subprocess.CalledProcessError):
            # What can't be read may have been a failure. Nothing before it counts.
            last, latest, open_run = dict.fromkeys(STEPS, damaged), {}, None
    runs = [r for r in listed_runs() if not r or r[0] != run_id]
    order, outcomes = [r and r[0] for r in runs], {r[0]: tuple(r[1:]) for r in runs if r}
    for name, passed in last.items():
        if isinstance(passed, str):
            continue
        run = passed["run"]
        since = order[order.index(run):] if run in order else []
        if since != begun[begun.index(run):] or any(outcomes[r] != reports.get(r) for r in since):
            last[name] = damaged
        elif not left or ended != left:
            last[name] = "what the runs here made isn't as the last one left it"
    return last


def changed(passed, tree, commit):
    """Every path that differs between a commit that passed and this one, or None when that can't be known for
    sure: the commit is gone, isn't named in full, isn't the tree that passed, or this one isn't built on it.
    Also None when anything but a plain file changed: a link or another repository can stand for any path."""
    def asks(*args):
        return subprocess.run(["git", "--no-replace-objects", *args], cwd=ROOT, capture_output=True, text=True, errors="surrogateescape")
    for args, wanted in ((("rev-parse", "--verify", "--quiet", "--end-of-options", passed + "^{commit}"), passed),
                         (("rev-parse", "--verify", "--quiet", "--end-of-options", passed + "^{tree}"), tree),
                         (("merge-base", "--is-ancestor", passed, commit), ""), (("status", "--porcelain"), "")):
        got = asks(*args)
        if got.returncode or got.stdout.strip() != wanted:
            return None
    # Plumbing, so no setting hides a change; and a rename is the old path gone and the new one added.
    got = asks("diff-tree", "-r", "--no-renames", "-z", "--end-of-options", passed, commit)
    entries = got.stdout.split("\0")[:-1]  # ":mode before, mode after, ..." and then its path, in turn
    plain = all(set(e.split()[:2]) <= {":000000", ":100644", ":100755", "000000", "100644", "100755"} for e in entries[::2])
    return None if got.returncode or len(entries) % 2 or not plain else entries[1::2]


def shown(path):
    """A path as it can be written in a report, whatever is in its name."""
    return "".join(c if c.isprintable() and c not in "`|" else ascii(c)[1:-1] if not c.isprintable() else "?" for c in path)


def reaches(path):
    """The checks a changed file can reach: all of them, unless it is known to stay out of reach of some."""
    for source, spared in [] if re.search(GLOBAL, path) else SOURCES:
        if re.fullmatch(source, path):
            return [n for n in STEPS if n not in spared]
    return list(STEPS)


def release(base_commit, commit):
    """Whether this commit changes Council's version against main: the commit that gets tagged and shipped.
    It is always proven whole, also on a repeat, and also once it is merged: then it is main itself, under
    whatever name the merge gave it. Not known counts as yes."""
    def versions(at):
        texts = [git("show", f"{at}:{path}") for path in VERSIONED]
        return [json.loads(texts[0])["version"], json.loads(texts[1])["version"], re.search(r'(?m)^version = "([^"]*)"', texts[2])[1]]
    try:
        before = {base_commit, *git("log", "-1", "--format=%P", commit).split()}
        return (git("rev-parse", f"{base_commit}^{{tree}}") == git("rev-parse", f"{commit}^{{tree}}")
                or any(versions(at) != versions(commit) for at in before)
                or git("log", "-1", "--format=%s", commit).startswith("release:"))
    except (subprocess.CalledProcessError, ValueError, KeyError, TypeError):
        return True


def keep(run_id, wanted):
    """Put files of this run beside the record, where the next run doesn't clear them: {file: sha256}."""
    files = [f for f in sorted(OUT.iterdir()) if f.is_file() and wanted(f.name)]
    (STORE / "runs" / run_id).mkdir(parents=True, exist_ok=True)
    for f in files:
        shutil.copy2(f, STORE / "runs" / run_id / f.name)
    return {f.name: hashlib.sha256(f.read_bytes()).hexdigest() for f in files}


def kept(passed):
    """The files of a pass, when all of them are still as they were written. Otherwise None."""
    files = {name: STORE / "runs" / passed["run"] / name for name in passed["files"]}
    try:
        return files if all(hashlib.sha256(f.read_bytes()).hexdigest() == passed["files"][n] for n, f in files.items()) else None
    except OSError:
        return None


def plan(run_id, commit, base_commit, mine, around, other, left, installed):
    """For --retry. ({check: its earlier pass, which stands}, {check: why it runs again})."""
    never = ("this worker and container can't be told from any other, so nothing is reused" if not mine else
             "the tools here don't all answer, or something they use can't be looked at, so nothing is reused" if not around else
             "files here are not as committed, or can't be told apart, so nothing is reused" if not other else
             "main itself, and a commit that changes the version, are always proven whole" if release(base_commit, commit) else None)
    if never:
        return {}, dict.fromkeys(STEPS, never)
    last, reused, why = last_runs(run_id, mine, around, other, left, installed), {}, {}
    for name in STEPS:
        passed = last.get(name, "it has not run here before")
        if isinstance(passed, str):
            why[name] = passed
            continue
        paths = changed(passed["commit"], passed["tree"], commit)
        hits = [p for p in paths or [] if name in reaches(p)]
        if paths is None:
            why[name] = f"its pass on `{passed['commit']}` can't be compared with this commit"
        elif hits:
            why[name] = f"`{shown(hits[0])}`{f' and {len(hits) - 1} more' if hits[1:] else ''} changed since its pass on `{passed['commit']}`"
        elif kept(passed) is None:
            why[name] = f"the report, log or pictures of its pass on `{passed['commit']}` are gone or were changed"
        else:
            reused[name] = passed
    # What is made and what uses it run together, or not at all.
    for _ in STEPS:
        for name, makers in NEEDS.items():
            for maker in makers:
                if name not in reused and reused.pop(maker, None):
                    why[maker] = f"{STEPS[name][1]} runs again and needs what this makes"
                if maker not in reused and reused.pop(name, None):
                    why[name] = f"{STEPS[maker][1]} runs again, and this needs what that makes"
    return reused, why


def report(result):
    reused = result.get("reused", [])
    headline = "PASS" if result["pass"] else "FAIL"
    if reused:
        headline += f", on a retry that took {len(reused)} of {len(reused) + len(result['steps'])} checks from earlier passes"
    lines = [f"**Council proof: {headline}**", "",
             f"Commit `{result['commit']}`, tree `{result['tree']}`, on top of {result['base']} `{result['base_commit']}`.", ""]
    if result.get("environment"):
        lines += [f"Ran with {result['environment']}.", ""]
    if result.get("earlier"):
        lines += [f"**Run {len(result['earlier']) + 1} of this commit in this container.** Earlier: {'; '.join(result['earlier'])}.", ""]
    lines += ["| Check | Result | Time |", "|---|---|---|"]
    for s in result["steps"]:
        lines.append(f"| {s['title']} | {'pass' if s['pass'] else '**FAIL**'}: {s['detail']} | {s['seconds']} s |")
    if reused:
        lines += ["", "**Not run again.** Each of these last ran in this worker's own container on the commit named, passed, and no "
                  "file it can read has changed since. The report, logs and pictures of each run are in a folder of their own.", "",
                  "| Check | Passed on commit | Result then | Time then | Evidence |", "|---|---|---|---|---|"]
        lines += [f"| {s['title']} | `{s['commit']}` | {s['detail']} | {s['seconds']} s | `reused/{s['run']}/` |" for s in reused]
    if result.get("retry"):
        ran = [f"{s['title']}: {result['why'][s['name']]}" for s in result["steps"] if s["name"] in result["why"]]
        lines += ["", ("Run again, and why. " if reused else "Asked to retry, but nothing could be taken from an earlier pass. ") + "; ".join(ran) + "."
                  if ran else "Nothing had to run again.",
                  "", "The checks above the reused ones ran on this commit; the reused ones did not. A review, and a commit that changes "
                  "the version or is main itself, run every check: `python3 scripts/proof.py`."]
    return "\n".join(lines) + "\n"


def install_rust():
    url = RUSTUP.format(os.uname().machine)
    with urllib.request.urlopen(url, timeout=120) as got:
        program = got.read()
    with urllib.request.urlopen(url + ".sha256", timeout=120) as got:
        expected = got.read().split()[0].decode()
    if hashlib.sha256(program).hexdigest() != expected:
        cannot("The Rust installer's checksum doesn't match, so it was not run.")
    with tempfile.TemporaryDirectory() as folder:
        installer = Path(folder) / "rustup-init"
        installer.write_bytes(program)
        installer.chmod(0o755)
        subprocess.run([str(installer), "-y", "--profile", "minimal", "--default-toolchain", "stable"], check=True)


def root_access():
    """What to put before a command that needs root, or None when nobody here can be root."""
    if not os.geteuid():
        return []
    try:
        return None if subprocess.run(["sudo", "-n", "true"], capture_output=True).returncode else ["sudo"]
    except OSError:
        return None


def answers(command, timeout=60):
    """A command's output, or None when it fails or can't run."""
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=timeout)
    except (OSError, UnicodeError, subprocess.TimeoutExpired):
        return None
    return None if done.returncode else done.stdout.strip()


def built():
    """Whether the image is here and up to date."""
    return answers(["docker", "image", "inspect", "-f", "{{.Id}}", TAG]) is not None


def why_not_built(output):
    """The lines of a failed build that name the cause, or its end when none do."""
    # Docker puts a step number and a time before each line, and repeats the last ones.
    lines = [re.sub(r"^(#\d+ )?(\d+\.\d+ )?", "", line).strip() for line in output.splitlines()]
    for kind in (r"Err:|E: ", "ERROR: ", "."):  # apt's own words before Docker's
        named = list(dict.fromkeys(line for line in lines if re.match(kind, line)))
        if named:
            return "\n".join(f"  {line[:300]}" for line in named[-12:])
    return "  It printed nothing."


PROXIES = ("http_proxy", "https_proxy", "no_proxy", "HTTP_PROXY", "HTTPS_PROXY", "NO_PROXY")


def routes(flag):
    """The ways out of a container: name and Docker options. A machine's proxy settings may not hold inside
    one (in Codex they broke the build), so they come second. `flag` is how the command takes a variable."""
    ways = [("directly", [])]
    addresses = sorted({os.environ[k] for k in PROXIES[:2] + PROXIES[3:5] if os.environ.get(k)})
    if addresses:
        # A proxy on this machine's own address is only there for programs that share its network.
        local = any(re.search(r"(//|@|^)(localhost|127\.|\[::1\])", a) for a in addresses)
        shown = ", ".join(re.sub(r"^(\w+://)?.*@", r"\1", a) for a in addresses)  # never a password
        reach = ["--network", "host"] if local else []
        for host in [] if local else sorted({re.sub(r"^(\w+://)?(.*@)?", "", a).split("/")[0].rsplit(":", 1)[0] for a in addresses}):
            try:  # a container doesn't read this machine's /etc/hosts
                reach += ["--add-host", f"{host}:{socket.gethostbyname(host)}"]
            except (OSError, UnicodeError):
                pass  # it may still know the name itself
        ways.append((f"through this machine's proxy ({shown})",
                     [*reach, *(a for k in PROXIES if os.environ.get(k) for a in (flag, k))]))
    return ways


def build_image():
    """Build the image unless it is here. A new task may start without it, or need a newer one."""
    if built():
        return
    failed = []
    STATE.mkdir(parents=True, exist_ok=True)
    # Docker keeps files in the home folder, which may be read-only. Settings and logins that are there still count.
    env = {"BUILDX_CONFIG": str(STATE / "buildx"), **os.environ, "BUILDKIT_PROGRESS": "plain"}
    if not (Path.home() / ".docker").exists():
        env.setdefault("DOCKER_CONFIG", str(STATE / "docker"))
    for how, options in routes("--build-arg"):
        print(f"Building the Docker image that the proof runs in, connecting {how}. This takes a few minutes.", flush=True)
        done = subprocess.run(["docker", "build", *options, "-t", TAG, "-"], input=IMAGE, text=True,
                              env=env,  # plain output by variable: Docker's older builder refuses the option
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if not done.returncode:
            return
        failed.append(f"Connecting {how}:\n{why_not_built(done.stdout)}")
    cannot("**Council proof: NOT RUN.** The Docker image that the proof runs in can't be built here.\n" + "\n".join(failed) + "\n"
           "It needs Docker Hub (docker.io, docker.com), archive.ubuntu.com and security.ubuntu.com.\n"
           "Run scripts/proof.py --setup where those can be reached (docs/proof.md).")


def in_image(*args, name=None):
    """The command that runs this script in the image, on this same checkout under the same path."""
    home = STATE / "home"
    home.mkdir(parents=True, exist_ok=True)
    folders = {ROOT, STATE}
    # A linked worktree keeps its commits elsewhere.
    common = (ROOT / git("rev-parse", "--git-common-dir")).resolve()
    if ROOT not in common.parents:
        folders.add(common)
    mounts = [a for f in sorted(folders) for a in ("-v", f"{f}:{f}")]
    # Rootless Docker numbers users differently. Be whoever owns the checkout as seen from inside.
    asked = subprocess.run(["docker", "run", "--rm", "--network", "none", *mounts, TAG, "stat", "-c", "%u:%g", str(ROOT)],
                           capture_output=True, text=True)
    owner = asked.stdout.strip()
    if asked.returncode or not owner:
        cannot(f"**Council proof: NOT RUN.** Docker can't run a container on this checkout: {asked.stderr.strip()[-1000:]}")
    env = {"HOME": str(home)}
    if not owner.startswith("0:"):
        users = STATE / "passwd"  # some programs refuse a user without a name
        text = f"root:x:0:0:root:/root:/bin/bash\ncouncil:x:{owner}::{home}:/bin/bash\n"
        if not users.exists() or users.read_text() != text:  # a running proof may be reading it
            users.write_text(text)
        mounts += ["-v", f"{users}:/etc/passwd:ro"]
    # A cloud's proxy may sign connections itself: trust whom this machine trusts.
    trusted = [f for f in (os.environ.get("SSL_CERT_FILE"), "/etc/ssl/certs/ca-certificates.crt") if f and os.access(f, os.R_OK)]
    if trusted:
        mounts += ["-v", f"{Path(trusted[0]).resolve()}:/run/ca.pem:ro"]
        env |= dict.fromkeys(("SSL_CERT_FILE", "NODE_EXTRA_CA_CERTS", "CARGO_HTTP_CAINFO", "GIT_SSL_CAINFO"), "/run/ca.pem")
    settings = [a for k, v in env.items() for a in ("-e", f"{k}={v}")]
    ways, failed = routes("-e"), []
    way = ways[0][1]
    for how, options in ways if ways[1:] else []:
        tried = subprocess.run(["docker", "run", "--rm", *options, "--user", owner, *mounts, *settings, TAG, "curl", "-sSf", "-m", "15", "-o", "/dev/null",
                                "https://index.crates.io/config.json"], capture_output=True, text=True)
        if not tried.returncode:
            way = options
            break
        failed.append(f"  {how}: {tried.stderr.strip()[-300:]}")
    else:
        # After --setup that is no problem: everything has been downloaded.
        if failed:
            print("The Docker container can't reach crates.io:\n" + "\n".join(failed), flush=True)
    return ["docker", "run", "--rm", "--init", *(["--name", name] if name else []), *way, "--user", owner, *mounts, *settings,
            "-w", str(ROOT), TAG, "python3", "scripts/proof.py", *args]


def needs_image():
    """Whether the checks have to run in the image: something is missing, and only root could install it."""
    return not INSIDE and root_access() is None and bool(missing()) and answers(["docker", "version", "-f", "{{.Server.Version}}"]) is not None


def setup():
    """Everything the proof needs that isn't in the repository, downloads included: some environments
    (Codex cloud) only have the internet while they are being set up."""
    if needs_image():
        build_image()
        sys.exit(2 if subprocess.run(in_image("--setup")).returncode else 0)
    sudo = root_access()
    try:
        if not INSIDE and sudo is not None:
            # A third-party package source that can't be reached is no reason to stop.
            subprocess.run([*sudo, "apt-get", "update", "-qq"])
            subprocess.run([*sudo, "apt-get", "install", "-y", "-qq", *PACKAGES], check=True)
        elif not INSIDE and missing():
            cannot("This container has neither root, sudo nor a working Docker, so --setup can't install system packages here.\n"
                   "Run it from the cloud environment's own install script instead (docs/proof.md).")
        if not said(["cargo", "--version"]):
            install_rust()
    except (OSError, subprocess.CalledProcessError) as e:
        cannot(f"--setup could not install everything: {e}")
    if shutil.which("npm"):
        subprocess.run(["npm", "ci"], cwd=ROOT)
    check()  # names what is still missing, Node included


def check(build=False):
    """Stop unless the proof can run here. Returns whether it has to run in the image."""
    if needs_image():
        if build:
            build_image()
        elif not built():
            cannot("**Council proof: NOT RUN.** The Docker image that the proof runs in is missing or out of date.\n"
                   "Run scripts/proof.py --setup to build it (docs/proof.md).")
        if subprocess.run(in_image("--check")).returncode:
            sys.exit(2)
        return True
    lacks = missing()
    if lacks:
        cannot("**Council proof: NOT RUN.** This container can't run it. Missing:\n" + "\n".join(f"- {m}" for m in lacks)
               + ("" if INSIDE or root_access() is not None else
                  "\nNobody can be root here, so the proof would run in Docker, but Docker doesn't answer.")
               + "\nRun scripts/proof.py --setup, or fix the cloud environment (docs/proof.md).")
    print(f"This container can run the proof: {environment()}", flush=True)
    return False


def lock(wait=False):
    """The lock that a run holds for as long as it lives, or None while another run has it."""
    LOCK.parent.mkdir(parents=True, exist_ok=True)
    handle = open(LOCK, "a+")
    try:
        fcntl.flock(handle, fcntl.LOCK_EX | (0 if wait else fcntl.LOCK_NB))
        return handle
    except BlockingIOError:
        handle.close()
        return None


def start(base, image=False, retry=False):
    """Run the checks in a process of their own. A lost connection ends this command, not that one."""
    held = lock()
    mode = ["--retry"] if retry else []
    if not held:
        running = LOCK.read_text().split()
        if running != [git("rev-parse", "HEAD"), *mode]:
            cannot(f"Another proof is running in this container, for commit {' '.join(running)}. Wait for it with --result.")
        print("A proof of this commit is already running here. Following it.", flush=True)
        return
    # Before anything of the last run is cleared: this can still find that the proof can't run.
    command = [sys.executable, str(Path(__file__).resolve()), "--run", "--base", base, *mode]
    name = "council-proof-" + hashlib.sha256(str(ROOT).encode()).hexdigest()[:12]
    if image:
        # Nobody holds the lock, so a container left from a run whose `docker` was killed is of no use.
        answers(["docker", "rm", "-f", name])
        command = in_image("--run", "--base", base, *mode, name=name)
    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir(parents=True)
    held.truncate(0)
    held.write(" ".join([git("rev-parse", "HEAD"), *mode]) + "\n")
    held.flush()
    with open(RUN_LOG, "w") as log:
        # It inherits the lock, which is free again when that process ends, however it ends.
        subprocess.Popen(command, cwd=ROOT, stdin=subprocess.DEVNULL,
                         stdout=log, stderr=subprocess.STDOUT, start_new_session=True, pass_fds=[held.fileno()])
    held.close()


def follow():
    """Show the run's output until it ends, then return what it found as an exit code."""
    if not RUN_LOG.exists():
        cannot("No proof was started in this container.")
    with open(RUN_LOG) as log:
        while True:
            ended = lock()
            print(log.read(), end="", flush=True)
            if ended:
                commit = LOCK.read_text().split()[0]
                ended.close()
                break
            time.sleep(1)
    if not (OUT / "proof.json").exists():
        cannot(f"The proof of commit {commit} ended without a result. Run it again. What was built is kept.")
    result = json.loads((OUT / "proof.json").read_text())
    if result["commit"] != git("rev-parse", "HEAD"):
        cannot(f"The report above is for commit {result['commit']}, which is not the one checked out now.")
    return 0 if result["pass"] else 1


def landed(base):
    if not (OUT / "proof.json").exists():
        cannot("No proof in this container. Run scripts/proof.py on the main commit instead.")
    proof = json.loads((OUT / "proof.json").read_text())
    git("fetch", "-q", "origin", "main")
    tree = git("rev-parse", f"{base}^{{tree}}")
    if proof.get("reused"):
        raise SystemExit(f"NOT PROVEN: the proof here took {len(proof['reused'])} checks from earlier passes. Run scripts/proof.py, which runs every check.")
    if not proof["pass"] or tree != proof["tree"]:
        raise SystemExit(f"NOT PROVEN: {base} is tree {tree}; the proof ({'pass' if proof['pass'] else 'fail'}) is for {proof['tree']}.\n"
                         "If something else merged first, check out main and run the proof there.")
    print(f"PROVEN: {base} is exactly the proven tree {tree}")


def prove(base, retry=False):
    commit, tree = git("rev-parse", "HEAD"), git("rev-parse", "HEAD^{tree}")
    base_commit = git("rev-parse", base)
    run_id = f"{os.getpid()}-{time.time_ns()}"
    note_run(run_id, commit, "cut off")
    done, active, drifted, broken_install = {}, {}, set(), None
    # The packages this commit locks, not whatever an earlier commit left installed. Before anything is compared: the
    # checks to leave out passed with packages, too.
    began = time.monotonic()
    try:
        run("packages", ["npm", "ci", "--prefer-offline"])
    except Failed as e:
        log = OUT / "packages.log"
        # npm's words for a package.json it can't read, or one that doesn't fit its lock file.
        if not re.search(r"^npm error code (EUSAGE|EJSONPARSE)$", log.read_text(), re.M):
            cannot(f"**Council proof: NOT RUN.** npm ci failed, {e} (log: {log})")
        broken_install = {"name": "packages", "title": "Locked npm packages", "pass": False, "seconds": round(time.monotonic() - began),
                          "detail": f"package.json and package-lock.json can't be installed as committed, so no other check ran (log: {log})"}
    installed = packages()
    mine, around = identity(os.environ), surroundings(os.environ)
    other, made = other_files(commit), {name: made_files(name) for name in MADE}
    left = left_behind(made)
    after = [r and r[0] for r in listed_runs()][-2:-1]  # the run before this one
    reused, why = plan(run_id, commit, base_commit, mine, around, other, left, installed) if retry and not broken_install else ({}, {})
    # Written before any check starts: from here on, a check that runs has no earlier pass to fall back on. When it
    # can't be written, the checkout's list has a run that the record doesn't, and that voids what came before.
    if not record({"event": "start", "run": run_id, "commit": commit, "after": after[0] if after else None, "fresh": [n for n in STEPS if n not in reused]}) and reused:
        reused, why = {}, dict.fromkeys(STEPS, "this run can't be written down, so nothing is reused")
    for name, passed in reused.items():
        for file, source in kept(passed).items():
            # A folder for each run: every one has a report, and all of those have the same name.
            (OUT / "reused" / passed["run"]).mkdir(parents=True, exist_ok=True)
            shutil.copy2(source, OUT / "reused" / passed["run"] / file)
        print(f"kept  {name}: passed on {passed['commit']}, nothing it reads has changed", flush=True)

    def as_begun():
        """Whether everything but the commit is still what this run began with, or made itself."""
        return bool(mine and around and other and installed and all(made.values())) and (mine, around, other, installed, made) == (
            identity(os.environ), surroundings(os.environ), other_files(commit), packages(), {name: made_files(name) for name in MADE})

    def finish(steps):
        # The reused checks passed on what was here at the start. If that is gone, there is nothing to say about them.
        if reused and not (as_begun() and all(kept(p) for p in reused.values())):
            steps.append({"name": "relied on", "title": "What the reused checks rely on", "pass": False, "seconds": 0,
                          "detail": "files, settings or tools changed while the other checks ran, so nothing can be reused. Run the proof again"})
        failed = ", ".join(s["name"] for s in steps if not s["pass"])
        result = {"run": run_id, "pass": not failed, "commit": commit, "tree": tree, "base": base, "base_commit": base_commit,
                  "environment": environment(), "earlier": earlier(run_id, commit), "steps": steps}
        if retry:
            result |= {"retry": True, "why": why, "reused": [{"name": n, "title": STEPS[n][1], "run": p["run"], "commit": p["commit"], "tree": p["tree"],
                                                            "detail": p["detail"], "seconds": p["seconds"]} for n, p in reused.items()]}
        note_run(run_id, commit, f"FAIL ({failed})" if failed else "PASS")
        (OUT / "proof.md").write_text(report(result))
        # Last: this file is what says that the run finished.
        (OUT / "proof.json.new").write_text(json.dumps(result, indent=2) + "\n")
        os.replace(OUT / "proof.json.new", OUT / "proof.json")
        print("\n" + report(result), flush=True)
        # Only now, with the report there, can this run's passes count later: a run cut off before this line has none.
        # They also need the run to have ended on the checkout, the tools and the worker it began with.
        sealed = not any(s["name"] in ("unchanged", "relied on") for s in steps) and as_begun()
        try:
            files = keep(run_id, REPORTS.__contains__)
            passed = {n: {"detail": s["detail"], "seconds": s["seconds"],
                          "files": keep(run_id, lambda f, n=n: f.startswith((n + ".", n + "-")) or f in PICTURES.get(n, []))}
                      for s in steps if s["pass"] and (n := s["name"]) in STEPS} if sealed else {}
            for old in sorted((STORE / "runs").iterdir(), key=lambda f: f.stat().st_mtime)[:-KEPT_RUNS]:
                shutil.rmtree(old, ignore_errors=True)
        except OSError:
            return
        record({"event": "end", "run": run_id, "commit": commit, "tree": tree, "identity": mine, "surroundings": around, "other": other, "packages": installed and installed[0],
                "left": left_behind(made) if sealed else None, "sealed": sealed, "report": files, "passed": passed})

    if broken_install:
        return finish([broken_install])

    def column(names):
        for name in [n for n in names if n not in reused]:
            began = active[name] = time.monotonic()
            try:
                # Never on what an earlier run left behind: a build that stops halfway leaves an old front end and app.
                broken = [STEPS[m][1] for m in NEEDS.get(name, []) if not done.get(m, {}).get("pass")]
                if broken:
                    raise Failed(f"not run, because it needs {' and '.join(broken)}, which failed")
                # What something else changed there between two checks is never taken for what this one leaves.
                if name in WRITES and made[WRITES[name]] != made_files(WRITES[name]):
                    drifted.add(WRITES[name])
                detail, ok = STEPS[name][0](name), True
            except Exception as e:  # a crash in a check is a failed check, never a missing one
                log = OUT / f"{name}.log"
                detail, ok = f"{e} (log: {log})" if log.exists() else str(e), False
            seconds = round(time.monotonic() - began)
            done[name] = {"name": name, "title": STEPS[name][1], "pass": ok, "detail": detail, "seconds": seconds}
            if name in WRITES:
                maker, now = WRITES[name], made_files(WRITES[name])  # before anything else can change it
                # One that only uses what another made in place (Rust and `dist`) leaves that as it was.
                if maker != name and now and made[maker] and now[0] != made[maker][0]:
                    drifted.add(maker)
                made[maker] = None if maker in drifted else now
            del active[name]
            if not ok:
                failed = ", ".join(n for n, s in list(done.items()) if not s["pass"])
                note_run(run_id, commit, f"FAIL ({failed}), then cut off")
            print(f"{'pass' if ok else 'FAIL'}  {name}: {detail} ({seconds} s)", flush=True)

    # A silent hour of compiling looks like a dead worker to whoever watches it.
    over = threading.Event()

    def heartbeat():
        while not over.wait(HEARTBEAT):
            print("...   " + ", ".join(f"{n} {round(time.monotonic() - t)} s" for n, t in list(active.items())), flush=True)

    threading.Thread(target=heartbeat, daemon=True).start()
    threads = [threading.Thread(target=column, args=(c,)) for c in COLUMNS]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    column(AFTER)
    over.set()
    steps = [done[n] for n in STEPS if n not in reused]
    if git("rev-parse", "HEAD") != commit or git("status", "--porcelain"):
        steps.append({"name": "unchanged", "title": "Checkout unchanged", "pass": False, "seconds": 0,
                      "detail": "files or the commit changed while the checks ran"})
    finish(steps)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    what = parser.add_mutually_exclusive_group()
    for flag in ("--setup", "--check", "--result", "--landed"):
        what.add_argument(flag, action="store_true")
    what.add_argument("--run", action="store_true", help=argparse.SUPPRESS)  # the process that start() leaves running
    parser.add_argument("--retry", action="store_true", help="an author after a fix: don't run again what passed here and the fix can't reach")
    parser.add_argument("--base", default="origin/main", help="without an origin remote: the main commit this one must contain")
    args = parser.parse_args()
    # Where rustup puts cargo. A shell that started before --setup, or a new one after it, may not have it.
    os.environ["PATH"] += os.pathsep + str(Path.home() / ".cargo/bin")
    if args.landed:
        return landed(args.base)
    if args.run:
        return prove(args.base, args.retry)
    if args.retry and (args.setup or args.check or args.result):
        parser.error("--retry goes with a run, not with --setup, --check or --result")
    if args.setup or args.check or args.result:
        reason = refuse_reason(os.environ, "", True, args.base)
        if reason:
            cannot(reason)
        return follow() if args.result else setup() if args.setup else check() and None
    remote = "origin" in git("remote").split()
    if remote and args.base != "origin/main":
        cannot("--base is only for a checkout without an origin remote. Here the proof must be on the latest origin/main.")
    if remote:
        git("fetch", "-q", "origin", "main")
    elif args.base == "origin/main":
        # Codex cloud checkouts have no remote. The merger's --landed check still compares with the real main.
        cannot("This checkout has no origin remote. Pass --base with the origin/main commit named in the author's report.")
    if subprocess.run(["git", "cat-file", "-e", f"{args.base}^{{commit}}"], cwd=ROOT, capture_output=True).returncode:
        cannot(f"This checkout doesn't have the commit {args.base}. Fetch it first.")
    has_base = subprocess.run(["git", "merge-base", "--is-ancestor", args.base, "HEAD"], cwd=ROOT).returncode == 0
    reason = refuse_reason(os.environ, git("status", "--porcelain"), has_base, args.base)
    if reason:
        cannot(reason)
    start(args.base, check(build=True), args.retry)
    return follow()


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.CalledProcessError as e:  # git, before any check ran
        cannot(f"`{' '.join(e.cmd)}` failed: {(e.stderr or '').strip()}")
    except Exception as e:  # a defect in this script; Python's own exit code 1 would read as a failed check
        cannot(f"The proof script itself failed: {type(e).__name__}: {e}")
