#!/usr/bin/env python3
"""Prove that the checked-out commit works. This replaces the test jobs on GitHub.

    python3 scripts/proof.py --setup     # once per container: system libraries, Rust, downloads
    python3 scripts/proof.py --check     # seconds: can this container run the proof at all?
    python3 scripts/proof.py             # run every check, write the report
    python3 scripts/proof.py --result    # after a lost connection: wait for the run, show its report
    python3 scripts/proof.py --landed    # after the merge: is main exactly what was proven?

Exit code 0: proven. 1: a check failed. 2: nothing is known about the commit, because this container
can't run the proof or the run was cut off. Runs in a cloud worker's container, never on the user's
computers. See docs/proof.md.
"""
import argparse
import fcntl
import hashlib
import json
import os
import re
import shutil
import signal
import socket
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
CARGO = r"^test result: ok\. (?P<passed>\d+) passed; 0 failed; (?P<skipped>\d+) ignored; \d+ measured; (?P<left_out>\d+) filtered out"
VITEST = r"^\s*Tests\s+(?P<passed>\d+) passed(?: \| (?P<skipped>\d+) skipped)?"
UNITTEST = r"^Ran (?P<ran>\d+) tests? in .*\n\nOK(?: \((?:.*?skipped=(?P<skipped>\d+))?.*\))?$"


class Failed(Exception):
    pass


def cannot(why):
    """Stop without a verdict on the commit. Never exit code 1, which means a check failed."""
    print(f"{why}\nThis says nothing about the commit: it is neither proven nor failed.", file=sys.stderr, flush=True)
    sys.exit(2)


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout.strip()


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


def unsigned():
    """The environment for the Rust tests. A cloud container may sign every commit through a helper; the tests make
    thousands of throwaway commits in temporary folders, and signing those only takes time."""
    n = int(os.environ.get("GIT_CONFIG_COUNT") or 0)
    return {**os.environ, "GIT_CONFIG_COUNT": str(n + 1), f"GIT_CONFIG_KEY_{n}": "commit.gpgsign", f"GIT_CONFIG_VALUE_{n}": "false"}


def libtest(name, command, passed_elsewhere=frozenset()):
    """Run one Rust test program: every test compiled into it, except the ignored ones and those named in
    `passed_elsewhere`. Its own counts must say that exactly those ran. Returns (names that passed, number ignored)."""
    cwd, env = ROOT / "src-tauri", unsigned()
    listed, ignored = (re.findall(r"^(\S+): test$", run(name, [*command, "--", "--list", "--format", "terse", *only], cwd, env), re.M)
                       for only in ([], ["--ignored"]))
    every = set(listed) - set(ignored)
    if not every or len(set(listed)) != len(listed):
        raise Failed(f"`{' '.join(command)}` lists no tests, or one name twice")
    here = every - passed_elsewhere
    if not here:
        raise Failed(f"`{' '.join(command)}` has no test of its own")
    # Without a filter unless something is left out: then the names, each in full.
    chosen = ["--", "--exact", *sorted(here)] if here != every else []
    said = [m.groupdict() for m in re.finditer(CARGO, run(name, [*command, *chosen], cwd, env), re.M)]
    skipped = 0 if chosen else len(ignored)
    # Libtest runs what it lists and the filter lets through, so these three counts leave no room for another set.
    if said != [{"passed": str(len(here)), "skipped": str(skipped), "left_out": str(len(listed) - len(here) - skipped)}]:
        raise Failed(f"`{' '.join(command)}` did not run exactly the {len(here)} tests it had to")
    return here, len(ignored)


# What the app's own library passed in this run, for the headless check. Each run is a process of its own.
IN_APP = set()


def rust(name):
    IN_APP.clear()
    programs = (["--lib"], ["--test", "integration"], ["--test", "devices"])
    # Built together, so cargo compiles their parts side by side. The busy project runs later, on a quiet machine.
    run(name, ["cargo", "test", "--locked", *(a for p in (*programs, BUSY) for a in p), "--no-run"], ROOT / "src-tauri")
    passed = skipped = 0
    # The integration tests start the real `council mcp` helper with stand-in Claude and Codex programs.
    for program in programs:
        ran, left_out = libtest(name, ["cargo", "test", "--locked", *program])
        passed, skipped = passed + len(ran), skipped + left_out
        if program == ["--lib"]:
            IN_APP.update(ran)
    return f"{passed} tests passed, {skipped} skipped"


BUSY = ["--test", "busy"]


def busy(name):
    """Council on a made-up project as large and busy as a real one. It has time limits, so nothing else runs meanwhile.
    The report shows its times: they say when a step comes close to its limit."""
    output = run(name, ["cargo", "test", "--locked", *BUSY, "--", "--nocapture"], ROOT / "src-tauri", unsigned(), timeout=15 * 60)
    times = re.findall(r"^(\S.*?) +(\d+\.\d+) s$", output, re.M)
    if tests_run(output, CARGO) != (1, 0) or not times:
        raise Failed("the busy project's test did not run")
    return "; ".join(f"{what} {float(took):.1f} s" for what, took in times)


def headless_only():
    """How many tests only the headless build has: the command handlers' own, and the ones that
    scripts/orchestration-offline.py writes around them. Counted in the source, so one that is
    written but not compiled or not run shows."""
    sources = (ROOT / "src-tauri/src/orchestration/handler_tests.rs", ROOT / "scripts/orchestration-offline.py")
    return sum(len(re.findall(r"#\[(?:tokio::)?test\b", path.read_text())) for path in sources)


def offline(name):
    """The app's library built again without Tauri. A test that just passed in the build that ships isn't run a second
    time against stand-ins; when the Rust check didn't get that far, every test runs here. See docs/proof.md."""
    run(name, [sys.executable, "-B", "scripts/orchestration-offline.py"])
    ran, skipped = libtest(name, ["cargo", "test", "--manifest-path", "target/core/Cargo.toml", "--lib"], frozenset(IN_APP))
    own, written = sum(t.startswith("orchestration_commands::") for t in ran), headless_only()
    if not written or own != written:
        raise Failed(f"the headless build ran {own} of the {written} tests that only it has (orchestration_commands::)")
    return f"{len(ran)} tests passed, {skipped} skipped" + ("; the rest passed in the Rust check" if IN_APP else "")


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
    "busy": (busy, "A large, busy project"),
    "sandbox": (sandbox, "Artifact sandbox in the real app"),
    "restart": (restart, "Real app opens, closes and reopens"),
}
COLUMNS = [["frontend", "types", "tools"], ["build", "rust", "offline"]]
AFTER = ["busy", "sandbox", "restart"]  # need a quiet machine to be in time, and the last two the built app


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


def report(result):
    lines = [f"**Council proof: {'PASS' if result['pass'] else 'FAIL'}**", "",
             f"Commit `{result['commit']}`, tree `{result['tree']}`, on top of {result['base']} `{result['base_commit']}`.", ""]
    if result.get("environment"):
        lines += [f"Ran with {result['environment']}.", ""]
    if result.get("earlier"):
        lines += [f"**Run {len(result['earlier']) + 1} of this commit in this container.** Earlier: {'; '.join(result['earlier'])}.", ""]
    lines += ["| Check | Result | Time |", "|---|---|---|"]
    for s in result["steps"]:
        lines.append(f"| {s['title']} | {'pass' if s['pass'] else '**FAIL**'}: {s['detail']} | {s['seconds']} s |")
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
    except (OSError, subprocess.TimeoutExpired):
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


def start(base, image=False):
    """Run the checks in a process of their own. A lost connection ends this command, not that one."""
    held = lock()
    if not held:
        running = LOCK.read_text().strip()
        if running != git("rev-parse", "HEAD"):
            cannot(f"Another proof is running in this container, for commit {running}. Wait for it with --result.")
        print("A proof of this commit is already running here. Following it.", flush=True)
        return
    # Before anything of the last run is cleared: this can still find that the proof can't run.
    command = [sys.executable, str(Path(__file__).resolve()), "--run", "--base", base]
    name = "council-proof-" + hashlib.sha256(str(ROOT).encode()).hexdigest()[:12]
    if image:
        # Nobody holds the lock, so a container left from a run whose `docker` was killed is of no use.
        answers(["docker", "rm", "-f", name])
        command = in_image("--run", "--base", base, name=name)
    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir(parents=True)
    held.truncate(0)
    held.write(git("rev-parse", "HEAD") + "\n")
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
                commit = LOCK.read_text().strip()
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
    if not proof["pass"] or tree != proof["tree"]:
        raise SystemExit(f"NOT PROVEN: {base} is tree {tree}; the proof ({'pass' if proof['pass'] else 'fail'}) is for {proof['tree']}.\n"
                         "If something else merged first, check out main and run the proof there.")
    print(f"PROVEN: {base} is exactly the proven tree {tree}")


def prove(base):
    commit, tree = git("rev-parse", "HEAD"), git("rev-parse", "HEAD^{tree}")
    base_commit = git("rev-parse", base)
    run_id = f"{os.getpid()}-{time.time_ns()}"
    note_run(run_id, commit, "cut off")
    done, active = {}, {}

    def finish(steps):
        failed = ", ".join(s["name"] for s in steps if not s["pass"])
        result = {"pass": not failed, "commit": commit, "tree": tree, "base": base, "base_commit": base_commit,
                  "environment": environment(), "earlier": earlier(run_id, commit), "steps": steps}
        note_run(run_id, commit, f"FAIL ({failed})" if failed else "PASS")
        (OUT / "proof.md").write_text(report(result))
        # Last: this file is what says that the run finished.
        (OUT / "proof.json.new").write_text(json.dumps(result, indent=2) + "\n")
        os.replace(OUT / "proof.json.new", OUT / "proof.json")
        print("\n" + report(result), flush=True)

    # The packages this commit locks, not whatever an earlier commit left installed.
    began = time.monotonic()
    try:
        run("packages", ["npm", "ci", "--prefer-offline"])
    except Failed as e:
        log = OUT / "packages.log"
        # npm's words for a package.json it can't read, or one that doesn't fit its lock file.
        if not re.search(r"^npm error code (EUSAGE|EJSONPARSE)$", log.read_text(), re.M):
            cannot(f"**Council proof: NOT RUN.** npm ci failed, {e} (log: {log})")
        return finish([{"name": "packages", "title": "Locked npm packages", "pass": False, "seconds": round(time.monotonic() - began),
                        "detail": f"package.json and package-lock.json can't be installed as committed, so no other check ran (log: {log})"}])

    def column(names):
        for name in names:
            began = active[name] = time.monotonic()
            try:
                detail, ok = STEPS[name][0](name), True
            except Exception as e:  # a crash in a check is a failed check, never a missing one
                detail, ok = f"{e} (log: {OUT / f'{name}.log'})", False
            seconds = round(time.monotonic() - began)
            done[name] = {"name": name, "title": STEPS[name][1], "pass": ok, "detail": detail, "seconds": seconds}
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
    steps = [done[n] for n in STEPS]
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
    parser.add_argument("--base", default="origin/main", help="without an origin remote: the main commit this one must contain")
    args = parser.parse_args()
    # Where rustup puts cargo. A shell that started before --setup, or a new one after it, may not have it.
    os.environ["PATH"] += os.pathsep + str(Path.home() / ".cargo/bin")
    # No debugger is used here, and debug info makes every build slower and far larger. Council's image has the same.
    os.environ.setdefault("CARGO_PROFILE_DEV_DEBUG", "0")
    if args.landed:
        return landed(args.base)
    if args.run:
        return prove(args.base)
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
    start(args.base, check(build=True))
    return follow()


if __name__ == "__main__":
    try:
        sys.exit(main())
    except subprocess.CalledProcessError as e:  # git, before any check ran
        cannot(f"`{' '.join(e.cmd)}` failed: {(e.stderr or '').strip()}")
    except Exception as e:  # a defect in this script; Python's own exit code 1 would read as a failed check
        cannot(f"The proof script itself failed: {type(e).__name__}: {e}")
