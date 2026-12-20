"""Run the pinned Council receipt tests once. All generated files live in scratch."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import resource
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib

HERE = Path(__file__).resolve().parent
PINS = {
    "execution": ("9c767368a27df7d69efb3fc731597293db3b19f2",
                  "74e73d42356cd464bb190dfd8cff42eea8a5c0f8"),
    "evidence": ("9860ec139f35c56f5e17843d5cb32c72f8b026c5",
                 "15d8a846b9d1e18b49fb9725537a6db79bf52f46"),
    "cloud_review": ("19132d61abb1785bf395dc7085ffa9a94b952fbd",
                     "3bef860807762f5374720e3857074114e6ce1931"),
}
LOCK = "c0c13c10252d5fa5a394a54ad0dfa26075ac9331"
COUNTS = {"execution": 9, "cloud_review": 13, "handoff": 3}
TARGET = "x86_64-unknown-linux-gnu"
SCRATCH = Path("/run/media/system/NVME2TB/WAR/council-test")


class Stop(Exception):
    def __init__(self, status, message):
        self.status = status
        super().__init__(message)


def test_limits():
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    resource.setrlimit(resource.RLIMIT_AS, (1 << 30, 1 << 30))
    resource.setrlimit(resource.RLIMIT_CPU, (25, 25))


def command(args, cwd, env, timeout, *, testing=False):
    with subprocess.Popen(args, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          start_new_session=True, preexec_fn=test_limits if testing else None) as proc:
        try:
            out, err = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.communicate()
            raise Stop("timeout", f"{args[0]} exceeded {timeout}s")
    return subprocess.CompletedProcess(args, proc.returncode, out, err)


def local_blob(repo, commit, path, expected):
    # Disallow replace refs, partial-clone lazy fetching and remote transports.
    env = {"PATH": os.environ["PATH"], "GIT_ALLOW_PROTOCOL": "", "GIT_TERMINAL_PROMPT": "0"}

    def git(*args):
        result = command(["git", "--no-lazy-fetch", "--no-replace-objects", *args], repo, env, 5)
        if result.returncode:
            raise Stop("missing_input", f"local Git object {commit}:{path} ({expected}) unavailable")
        return result.stdout

    if git("rev-parse", "--verify", f"{commit}:{path}").strip() != expected.encode():
        raise Stop("invalid_input", f"unexpected blob for {commit}:{path}")
    data = git("cat-file", "blob", expected)
    digest = hashlib.sha1(b"blob %d\0" % len(data) + data).hexdigest()
    if digest != expected:
        raise Stop("invalid_input", f"corrupt blob {expected}")
    return data


def prepare_sources(repo, work):
    sources = {}
    for module, (commit, blob) in PINS.items():
        path = f"src-tauri/src/optimization/{module}.rs"
        sources[module] = local_blob(repo, commit, path, blob)
        lock = local_blob(repo, commit, "src-tauri/Cargo.lock", LOCK)

    stage(work, sources, lock)
    expected = set()
    for group, count in COUNTS.items():
        names = re.findall(rb"#\[test\]\s+fn (\w+)\(\)", sources[group])
        if len(names) != count or len(set(names)) != count:
            raise Stop("invalid_input", f"expected {count} distinct {group} tests")
        prefix = "execution::tests::handoff" if group == "handoff" else f"{group}::tests"
        expected.update(f"{prefix}::{name.decode()}" for name in names)
    return lock, expected


def stage(work, sources, lock):
    modules = "".join(f"mod {name};\n" for name in sources)
    # Add one test-only include at the private fixture boundary. Preserve all
    # original source bytes, including the nine tests, in the same module.
    execution = sources["execution"]
    anchor = b"    #[test]\n    fn controlled_exit_produces_v1_and_private_t202_fields()"
    if execution.count(anchor) != 1:
        raise Stop("invalid_input", "execution fixture boundary missing or ambiguous")
    sources["execution"] = execution.replace(anchor, b'    include!("handoff.rs");\n\n' + anchor)
    sources["handoff"] = (HERE / "handoff.rs").read_bytes()
    for module, data in sources.items():
        (work / f"{module}.rs").write_bytes(data)
    (work / "lib.rs").write_text(modules)
    (work / "Cargo.lock").write_bytes(lock)
    shutil.copyfile(HERE / "Cargo.toml.in", work / "Cargo.toml")


def check_lock(original, reduced, extra_pins=frozenset()):
    def packages(data):
        return tomllib.loads(data.decode())["package"]

    def key(p):
        return p["name"], p["version"], p.get("source"), p.get("checksum")

    pins = {key(p) for p in packages(original) if p.get("checksum")}
    selected = packages(reduced)
    deps = [key(p) for p in selected if p["name"] != "receipt_harness"]
    roots = [key(p) for p in selected if p["name"] == "receipt_harness"]
    # The reduced lock includes non-Linux target metadata. Only 23 crates
    # were required for the reference Linux build.
    count = 36 + len(extra_pins)
    if (roots != [("receipt_harness", "0.0.0", None, None)]
            or len(deps) != count or len(set(deps)) != count or not set(deps) <= pins
            or not extra_pins <= {(name, version) for name, version, _, _ in deps}):
        raise Stop("invalid_input", "dependency set differs from the pinned lock")


def tool_environment(work, *, fixtures=True):
    required = ["git", "rustc", "cargo", "cc"] + (["/usr/bin/printf"] if fixtures else [])
    missing = [name for name in required if not shutil.which(name)]
    if missing:
        raise Stop("missing_tool", ", ".join(missing))
    if (sys.platform, platform.machine()) != ("linux", "x86_64"):
        raise Stop("missing_tool", f"requires {TARGET}")
    env = {k: os.environ[k] for k in ("PATH", "HOME", "CARGO_HOME", "RUSTUP_HOME",
                                      "RUSTUP_TOOLCHAIN") if k in os.environ}
    env.update(TMPDIR=str(work), CARGO_TARGET_DIR=str(work / "target"), LC_ALL="C",
               CARGO_NET_OFFLINE="true", CARGO_INCREMENTAL="0", CARGO_PROFILE_TEST_DEBUG="0",
               RUSTUP_AUTO_INSTALL="0")
    for name in required:
        if name == "cc":
            continue
        flags = ["--no-lazy-fetch", "--no-replace-objects"] if name == "git" else []
        probe = command([name, *flags, "--version"], work, env, 5)
        if probe.returncode or (name == "/usr/bin/printf" and b"GNU coreutils" not in probe.stdout):
            raise Stop("missing_tool", f"unavailable or incompatible {name}")
    return env


def build(work, env, original, extra_pins=frozenset(), *, program=False):
    def cargo(args, timeout, failure):
        result = command(["cargo", *args], work, env, timeout)
        if result.returncode:
            message = result.stderr.decode(errors="replace")[-2000:]
            raise Stop(failure, f"cargo {args[0]} exited {result.returncode}\n{message}")
        return result.stdout

    # Prune Council's app lock only inside this disposable, standalone workspace.
    cargo(["update", "--workspace", "--offline"], 30, "missing_input")
    check_lock(original, (work / "Cargo.lock").read_bytes(), extra_pins)
    cargo(["metadata", "--format-version=1", "--filter-platform", TARGET, "--frozen"],
          30, "missing_input")
    target = ["build", "--bin", "receipt_harness"] if program else ["test", "--lib", "--no-run"]
    output = cargo([*target, "--frozen", "-j", "2",
                    "--message-format=json-render-diagnostics"], 90, "build_failed")
    binaries = []
    for line in output.splitlines():
        msg = json.loads(line)
        if (msg["reason"] == "compiler-artifact" and msg["target"]["name"] == "receipt_harness"
                and msg["profile"]["test"] == (not program) and msg.get("executable")):
            binaries.append(Path(msg["executable"]).resolve())
    if (len(binaries) != 1 or not binaries[0].is_relative_to(work / "target")
            or not binaries[0].is_file()):
        raise Stop("build_failed", "expected one fresh receipt executable")
    return binaries[0]


def verify_run(result, expected, counts=COUNTS, filtered=27):
    lines = [line for line in result.stdout.decode(errors="replace").splitlines() if line]
    count = sum(counts.values())
    summary = (rf"test result: ok\. {count} passed; 0 failed; 0 ignored; 0 measured; "
               rf"{filtered} filtered out; finished in \d+\.\d+s")
    if (result.returncode or len(expected) != count or not lines or lines[0] != f"running {count} tests"
            or sorted(lines[1:-1]) != sorted(f"test {name} ... ok" for name in expected)
            or not re.fullmatch(summary, lines[-1])):
        tail = (result.stdout + result.stderr).decode(errors="replace")[-2000:]
        raise Stop("tests_failed", f"exit {result.returncode}, expected all {count} named passes\n{tail}")


def run(repo, scratch, *, prepare=prepare_sources, counts=COUNTS, filtered=27, extra_pins=frozenset()):
    start = time.monotonic()
    launched = finished = None
    try:
        if not repo.is_dir() or not scratch.is_dir():
            raise Stop("missing_input", "local repository or scratch directory missing")
        with tempfile.TemporaryDirectory(prefix="receipt-", dir=scratch) as directory:
            work = Path(directory).resolve()
            env = tool_environment(work)
            original, expected = prepare(repo, work)
            if not expected or len(expected) != sum(counts.values()):
                raise Stop("invalid_input", "empty or incomplete test selection")
            binary = build(work, env, original, extra_pins)
            args = [str(binary), "--exact", "--test-threads=1", "--color=never",
                    "--format=pretty", *sorted(expected)]
            launched = time.monotonic()
            result = command(args, work, env, 30, testing=True)
            finished = time.monotonic()
            verify_run(result, expected, counts, filtered)
        report = {"status": "passed", "counts": counts}
    except Stop as error:
        report = {"status": error.status, "error": str(error)}
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        report = {"status": "error", "error": str(error)}
    report["preparation_seconds"] = round((launched or time.monotonic()) - start, 6)
    report["execution_seconds"] = (None if launched is None else
                                   round((finished or time.monotonic()) - launched, 6))
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, default=HERE.parents[2],
                        help="local Council checkout or bare Git repository")
    parser.add_argument("--scratch", type=Path, default=SCRATCH if SCRATCH.is_dir() else Path("/dev/shm"))
    options = parser.parse_args()
    report = run(options.repo, options.scratch)
    print(json.dumps(report))
    sys.exit(0 if report["status"] == "passed" else 1)
