#!/usr/bin/env python3
"""Prove that the checked-out commit works. This replaces the test jobs on GitHub.

    python3 scripts/proof.py --setup     # once per container: system libraries
    python3 scripts/proof.py             # run every check, write the report
    python3 scripts/proof.py --landed    # after the merge: is main exactly what was proven?

Runs in a cloud worker's container, never on the user's computers. See docs/proof.md.
"""
import argparse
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
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "src-tauri/target/proof"
APP = OUT / "council"
PACKAGES = """build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev
 libjavascriptcoregtk-4.1-dev librsvg2-dev libayatana-appindicator3-dev libssl-dev libxdo-dev cmake clang
 libclang-dev libvulkan-dev glslc gstreamer1.0-plugins-base gstreamer1.0-plugins-good xvfb dbus-x11
 imagemagick""".split()
TIMEOUT = 45 * 60

# How each test runner reports (tests passed, tests skipped). A step fails unless some test really ran,
# so a filter or a broken runner that runs nothing can't count as a pass.
CARGO = r"^test result: ok\. (?P<passed>\d+) passed; 0 failed; (?P<skipped>\d+) ignored"
VITEST = r"^\s*Tests\s+(?P<passed>\d+) passed(?: \| (?P<skipped>\d+) skipped)?"
UNITTEST = r"^Ran (?P<ran>\d+) tests? in .*\n\nOK(?: \((?:.*?skipped=(?P<skipped>\d+))?.*\))?$"


class Failed(Exception):
    pass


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


def refuse_reason(environ, dirty, has_base, base):
    if environ.get("CLAUDE_CODE_REMOTE") != "true" and environ.get("COUNCIL_PROOF_CLOUD") != "1":
        return ("This doesn't look like a cloud container. The proof must never run on the user's computers.\n"
                "In a cloud worker that isn't recognised (Codex), set COUNCIL_PROOF_CLOUD=1.")
    if dirty:
        return "Commit your changes first: the proof is for a commit.\n" + dirty
    if not has_base:
        return f"Merge {base} into this branch first, so that what is proven is what will land."
    return None


def report(result):
    lines = [f"**Council proof: {'PASS' if result['pass'] else 'FAIL'}**", "",
             f"Commit `{result['commit']}`, tree `{result['tree']}`, on top of {result['base']} `{result['base_commit']}`.", "",
             "| Check | Result | Time |", "|---|---|---|"]
    for s in result["steps"]:
        lines.append(f"| {s['title']} | {'pass' if s['pass'] else '**FAIL**'}: {s['detail']} | {s['seconds']} s |")
    return "\n".join(lines) + "\n"


def setup():
    sudo = [] if os.geteuid() == 0 else ["sudo"]
    subprocess.run([*sudo, "apt-get", "update", "-qq"], check=True)
    subprocess.run([*sudo, "apt-get", "install", "-y", "-qq", *PACKAGES], check=True)


def landed(base):
    if not (OUT / "proof.json").exists():
        raise SystemExit("No proof in this container. Run scripts/proof.py on the main commit instead.")
    proof = json.loads((OUT / "proof.json").read_text())
    git("fetch", "-q", "origin", "main")
    tree = git("rev-parse", f"{base}^{{tree}}")
    if not proof["pass"] or tree != proof["tree"]:
        raise SystemExit(f"NOT PROVEN: {base} is tree {tree}; the proof ({'pass' if proof['pass'] else 'fail'}) is for {proof['tree']}.\n"
                         "If something else merged first, check out main and run the proof there.")
    print(f"PROVEN: {base} is exactly the proven tree {tree}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--setup", action="store_true")
    parser.add_argument("--landed", action="store_true")
    parser.add_argument("--base", default="origin/main", help="without an origin remote: the main commit this one must contain")
    args = parser.parse_args()
    if args.landed:
        return landed(args.base)
    remote = "origin" in git("remote").split()
    if remote and args.base != "origin/main":
        raise SystemExit("--base is only for a checkout without an origin remote. Here the proof must be on the latest origin/main.")
    if remote:
        git("fetch", "-q", "origin", "main")
    elif args.base == "origin/main" and not args.setup:
        # Codex cloud checkouts have no remote. The merger's --landed check still compares with the real main.
        raise SystemExit("This checkout has no origin remote. Pass --base with the origin/main commit named in the author's report.")
    has_base = subprocess.run(["git", "merge-base", "--is-ancestor", args.base, "HEAD"], cwd=ROOT).returncode == 0
    reason = refuse_reason(os.environ, "" if args.setup else git("status", "--porcelain"), has_base or args.setup, args.base)
    if reason:
        raise SystemExit(reason)
    if args.setup:
        return setup()
    missing = [t for t in ("cargo", "npm", "npx", "xvfb-run", "dbus-run-session", "import", "identify") if not shutil.which(t)]
    if missing:
        raise SystemExit(f"Can't prove anything here yet (missing: {', '.join(missing)}). Run scripts/proof.py --setup.")

    shutil.rmtree(OUT, ignore_errors=True)
    OUT.mkdir(parents=True)
    commit, tree = git("rev-parse", "HEAD"), git("rev-parse", "HEAD^{tree}")
    base_commit = git("rev-parse", args.base)
    # The packages this commit locks, not whatever an earlier commit left installed.
    try:
        run("packages", ["npm", "ci"])
    except Failed as e:
        raise SystemExit(f"Can't prove anything here: npm ci failed, {e} (log: {OUT / 'packages.log'})")
    done = {}

    def column(names):
        for name in names:
            began = time.monotonic()
            try:
                detail, ok = STEPS[name][0](name), True
            except Exception as e:  # a crash in a check is a failed check, never a missing one
                detail, ok = f"{e} (log: {OUT / f'{name}.log'})", False
            seconds = round(time.monotonic() - began)
            done[name] = {"name": name, "title": STEPS[name][1], "pass": ok, "detail": detail, "seconds": seconds}
            print(f"{'pass' if ok else 'FAIL'}  {name}: {detail} ({seconds} s)", flush=True)

    threads = [threading.Thread(target=column, args=(c,)) for c in COLUMNS]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    column(AFTER)
    steps = [done[n] for n in STEPS]
    if git("rev-parse", "HEAD") != commit or git("status", "--porcelain"):
        steps.append({"name": "unchanged", "title": "Checkout unchanged", "pass": False, "seconds": 0,
                      "detail": "files or the commit changed while the checks ran"})
    result = {"pass": all(s["pass"] for s in steps), "commit": commit, "tree": tree, "base": args.base,
              "base_commit": base_commit, "steps": steps}
    (OUT / "proof.json").write_text(json.dumps(result, indent=2) + "\n")
    (OUT / "proof.md").write_text(report(result))
    print("\n" + report(result))
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    sys.exit(main())
